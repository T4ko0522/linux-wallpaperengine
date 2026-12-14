//! Linux daemon transport. One bounded, nonblocking loop owns control state;
//! sockets never own accepted execution work.
pub mod audio_service;
mod control;
mod endpoint;
mod execution;
pub mod playback;
mod playback_capture;
mod playback_preview;
mod playback_window;
mod property_query;
pub mod signal;
pub mod threaded_backend;
pub use control::{Clock, Execution, Unavailable};
use control::{Control, rejection};
pub(crate) use execution::log_wallpaper_failure;
pub use execution::{Backend, BackendCommand, BackendEvent, SettingsExecution};
pub use property_query::{PropertyQueries, format_properties};
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read},
    os::unix::net::{UnixListener, UnixStream},
    time::{Duration, Instant},
};
pub use wallpaperengine_protocol::client::Endpoint;
use wallpaperengine_protocol::*;
use wallpaperengine_runtime::{StateNotification, Subscription};
const MAX_CONNECTIONS: usize = 64;
const MAX_WRITERS: usize = 64;
const MAX_WRITE_BYTES: usize = 2 * MAX_BODY_BYTES;
const FRAME_DEADLINE: Duration = Duration::from_secs(5);
struct Pending {
    writer: FrameWriter,
    bytes: usize,
}
struct Connection {
    id: u64,
    socket: UnixStream,
    decoder: Decoder,
    output: VecDeque<Pending>,
    bytes: usize,
    subscription: Option<Subscription>,
    closing: bool,
    partial_since: Option<Instant>,
    output_since: Option<Instant>,
    pending: Vec<RequestKey>,
    // Accepted keys are bounded by the runtime's admission limits. Query result
    // replies remain available after disconnect without connection-local state.
}
impl Connection {
    fn enqueue(&mut self, message: Message) -> bool {
        let Ok(message) = validate(message) else {
            return false;
        };
        let Ok(encoded) = encode(&message) else {
            return false;
        };
        if self.output.len() >= MAX_WRITERS || self.bytes + encoded.len() > MAX_WRITE_BYTES {
            return false;
        }
        if self.output.is_empty() {
            self.output_since = Some(Instant::now());
        }
        self.bytes += encoded.len();
        self.output.push_back(Pending {
            writer: FrameWriter::new(&message).expect("already encoded"),
            bytes: encoded.len(),
        });
        true
    }
    fn flush(&mut self) -> bool {
        if self
            .output_since
            .is_some_and(|t| t.elapsed() > FRAME_DEADLINE)
        {
            return false;
        }
        // One frame per connection per tick: a hot peer cannot monopolize loop.
        if let Some(pending) = self.output.front_mut() {
            match pending.writer.write_to(&mut self.socket) {
                Ok(()) => {
                    let pending = self.output.pop_front().unwrap();
                    self.bytes -= pending.bytes;
                    if self.output.is_empty() {
                        self.output_since = None;
                    }
                }
                Err(Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => return false,
            }
        }
        !self.closing || !self.output.is_empty()
    }
}
pub struct Server<E = Unavailable> {
    listener: UnixListener,
    control: Control<E>,
    _lock: File,
    _endpoint: Endpoint,
    connections: Vec<Connection>,
    next_connection: u64,
}
impl Server<Unavailable> {
    pub fn bind(endpoint: &Endpoint) -> io::Result<Self> {
        Self::with_execution(endpoint, Unavailable)
    }
}
impl<E: Execution> Server<E> {
    pub fn with_execution(endpoint: &Endpoint, execution: E) -> io::Result<Self> {
        Self::with_execution_factory(endpoint, || Ok(execution))
    }
    /// Acquire the singleton lock before constructing any execution workers.
    pub fn with_execution_factory(
        endpoint: &Endpoint,
        factory: impl FnOnce() -> io::Result<E>,
    ) -> io::Result<Self> {
        Self::with_config_factory(endpoint, None, factory)
    }
    pub fn with_config_factory(
        endpoint: &Endpoint,
        config: Option<&std::path::Path>,
        factory: impl FnOnce() -> io::Result<E>,
    ) -> io::Result<Self> {
        let (listener, lock) = endpoint::bind(endpoint, config)?;
        let execution = factory()?;
        let mut random = [0u8; 16];
        File::open("/dev/urandom")?.read_exact(&mut random)?;
        let boot = BootId::new(format!(
            "{}-{}",
            std::process::id(),
            random
                .iter()
                .map(|v| format!("{v:02x}"))
                .collect::<String>()
        ))
        .expect("bounded boot ID");
        let mut control = Control::new(boot, execution);
        if let Err(code) = control
            .execution
            .tick(&mut control.ledger, &mut control.hub)
        {
            control.state_error = Some(ProtocolError {
                code,
                message: "initial execution state is unavailable".into(),
            });
        } else {
            control.state_error = control.execution.state_error();
        }
        Ok(Self {
            listener,
            _lock: lock,
            _endpoint: endpoint.clone(),
            control,
            connections: vec![],
            next_connection: 1,
        })
    }
    /// Publish an actual execution-state snapshot, never a predicted success.
    pub fn publish(
        &mut self,
        generation: ConfigGeneration,
        outputs: Vec<OutputState>,
        sessions: Vec<SessionState>,
    ) -> Result<(), ErrorCode> {
        publish_state(&mut self.control.hub, generation, outputs, sessions)
    }
    fn restart_error(&self) -> io::Error {
        let mut message = "execution owner stopped; restart daemon with a new boot ID; pending results are unknown".to_owned();
        if let Some(error) = self.control.execution.state_error() {
            message.push_str(&format!("; last execution error: {}", error.message));
        }
        io::Error::other(message)
    }
    pub fn tick(&mut self) -> io::Result<()> {
        if self.control.execution.restart_required() {
            return Err(self.restart_error());
        }
        for _ in 0..MAX_CONNECTIONS {
            match self.listener.accept() {
                Ok((socket, _)) => {
                    if self.connections.len() >= MAX_CONNECTIONS
                        || endpoint::authenticate(&socket).is_err()
                    {
                        continue;
                    }
                    socket.set_nonblocking(true)?;
                    let id = self.next_connection;
                    self.next_connection = self
                        .next_connection
                        .checked_add(1)
                        .ok_or_else(|| io::Error::other("connection identities exhausted"))?;
                    self.connections.push(Connection {
                        id,
                        socket,
                        decoder: Decoder::new(),
                        output: VecDeque::new(),
                        bytes: 0,
                        subscription: None,
                        closing: false,
                        partial_since: None,
                        output_since: None,
                        pending: vec![],
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        let message_limit = self.control.execution.control_message_limit();
        for connection in &mut self.connections {
            if !connection.closing {
                connection
                    .decoder
                    .set_body_limit(message_limit)
                    .map_err(|error| {
                        io::Error::other(format!("invalid control message limit: {error}"))
                    })?;
                let mut buffer = [0u8; 8192];
                match connection.socket.read(&mut buffer) {
                    Ok(0) => connection.closing = true,
                    Ok(n) => {
                        connection.partial_since.get_or_insert_with(Instant::now);
                        let mut offset = 0;
                        while offset < n {
                            match connection.decoder.feed(&buffer[offset..n]) {
                                Ok((used, message)) => {
                                    offset += used;
                                    if let Some(message) = message {
                                        connection.partial_since = if offset == n {
                                            None
                                        } else {
                                            Some(Instant::now())
                                        };
                                        let reply = self.control.handle_connection(
                                            connection.id,
                                            message,
                                            &mut connection.subscription,
                                        );
                                        if let Message::Accepted { key } = &reply {
                                            if matches!(
                                                self.control.ledger.result(key),
                                                ResultState::Pending {}
                                            ) && !connection.pending.contains(key)
                                            {
                                                connection.pending.push(key.clone());
                                            }
                                        }
                                        let replay = if let Message::Accepted { key } = &reply {
                                            match self.control.ledger.result(key) {
                                                ResultState::Terminal { outcome } => {
                                                    Some(Message::Completed {
                                                        key: key.clone(),
                                                        outcome,
                                                    })
                                                }
                                                ResultState::Unknown { reason } => {
                                                    Some(Message::Reply {
                                                        id: key.request_id.clone(),
                                                        result: QueryResult::Result {
                                                            target: key.clone(),
                                                            result: ResultState::Unknown { reason },
                                                        },
                                                    })
                                                }
                                                ResultState::Pending {} => None,
                                            }
                                        } else {
                                            None
                                        };
                                        if !connection.enqueue(reply) {
                                            connection.closing = true;
                                            break;
                                        }
                                        if let Some(replay) = replay {
                                            if !connection.enqueue(replay) {
                                                connection.closing = true;
                                                break;
                                            }
                                        }
                                    }
                                }
                                Err(error) => {
                                    let code = if matches!(error, Error::UnsupportedVersion(_)) {
                                        ErrorCode::UnsupportedVersion
                                    } else {
                                        ErrorCode::InvalidMessage
                                    };
                                    connection.enqueue(rejection(
                                        None,
                                        code,
                                        "invalid control frame",
                                    ));
                                    connection.closing = true;
                                    break;
                                }
                            }
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) => {}
                    Err(_) => connection.closing = true,
                }
                if connection
                    .partial_since
                    .is_some_and(|start| start.elapsed() > FRAME_DEADLINE)
                {
                    connection.closing = true;
                }
            }
            // Stop polling when writer is occupied: StateHub's bounded ring then
            // detects missed revisions and emits ResyncRequired after it drains.
            if !connection.closing
                && connection.output.is_empty()
                && self.control.state_error.is_none()
            {
                if let Some(sub) = connection.subscription {
                    if let Some(event) = self.control.hub.poll(sub) {
                        let message = match event {
                            StateNotification::Changed { previous, snapshot } => {
                                Message::StateChanged {
                                    previous,
                                    snapshot: (*snapshot).clone(),
                                }
                            }
                            StateNotification::ResyncRequired { boot_id, reason } => {
                                Message::ResyncRequired { boot_id, reason }
                            }
                        };
                        if !connection.enqueue(message) {
                            connection.closing = true;
                        }
                    }
                }
            }
        }
        while let Some(dispatch) = self.control.ledger.next_dispatch() {
            self.control.execution.start(dispatch);
        }
        // Live completions come from the ledger even when history cannot retain
        // their payload. No disconnected client owns this execution lifetime.
        let previous_error = self.control.state_error.clone();
        let completed = match self
            .control
            .execution
            .tick(&mut self.control.ledger, &mut self.control.hub)
        {
            Ok(completed) => {
                self.control.state_error = self.control.execution.state_error();
                completed
            }
            Err(code) => {
                self.control.state_error = Some(ProtocolError {
                    code,
                    message:
                        "execution state publication failed; Status and Resync are unavailable"
                            .into(),
                });
                vec![]
            }
        };
        if self.control.execution.restart_required() {
            return Err(self.restart_error());
        }
        if self.control.state_error != previous_error && self.control.state_error.is_some() {
            let boot_id = self.control.hub.snapshot().cursor.boot_id.clone();
            for connection in &mut self.connections {
                if let Some(sub) = connection.subscription.take() {
                    // Stop the old stream as well as invalidating the client cursor.
                    // Recovery requires a fresh explicit Resync registration.
                    self.control.hub.unsubscribe(sub);
                    if !connection.enqueue(Message::ResyncRequired {
                        boot_id: boot_id.clone(),
                        reason: ResyncReason::RevisionGap,
                    }) {
                        connection.closing = true;
                    }
                }
            }
        }
        for completed in completed {
            let message = completed.into_message();
            let Message::Completed { key, .. } = &message else {
                unreachable!()
            };
            for connection in &mut self.connections {
                if let Some(index) = connection.pending.iter().position(|k| k == key) {
                    connection.pending.swap_remove(index);
                    // A subscribed requester sees the applied/saved revision before
                    // its terminal event. Slow peers retain the normal bounded queue.
                    if let Some(sub) = connection
                        .subscription
                        .filter(|_| self.control.state_error.is_none())
                    {
                        while let Some(event) = self.control.hub.poll(sub) {
                            let event = match event {
                                StateNotification::Changed { previous, snapshot } => {
                                    Message::StateChanged {
                                        previous,
                                        snapshot: (*snapshot).clone(),
                                    }
                                }
                                StateNotification::ResyncRequired { boot_id, reason } => {
                                    Message::ResyncRequired { boot_id, reason }
                                }
                            };
                            if !connection.enqueue(event) {
                                connection.closing = true;
                                break;
                            }
                        }
                    }
                    if !connection.enqueue(message.clone()) {
                        connection.closing = true;
                    }
                }
            }
        }
        self.connections.retain_mut(|connection| {
            if connection.flush() {
                true
            } else {
                self.control.execution.connection_closed(connection.id);
                if let Some(sub) = connection.subscription {
                    self.control.hub.unsubscribe(sub);
                }
                false
            }
        });
        Ok(())
    }
    pub fn run(self) -> io::Result<()> {
        self.run_until(|| false)
    }
    /// Stop at a tick boundary without changing saved playback intent.
    /// Dropping self drains the execution owner before releasing the lock.
    pub fn run_until(mut self, stop: impl Fn() -> bool) -> io::Result<()> {
        let serving = loop {
            if stop() {
                break Ok(());
            }
            if let Err(error) = self.tick() {
                break Err(error);
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        let Self {
            listener,
            control,
            _lock,
            _endpoint,
            connections: _connections,
            next_connection: _,
        } = self;
        drop(listener);
        // Field order also protects the lock if explicit shutdown unwinds.
        struct Draining<E> {
            control: Control<E>,
            _lock: File,
        }
        let mut draining = Draining { control, _lock };
        let shutdown = draining.control.execution.shutdown();
        serving.and(shutdown)
    }
}

// Validate all wire envelopes before StateHub atomically publishes a revision.
fn publish_state(
    hub: &mut wallpaperengine_runtime::StateHub,
    generation: ConfigGeneration,
    outputs: Vec<OutputState>,
    sessions: Vec<SessionState>,
) -> Result<(), ErrorCode> {
    let mut snapshot = (*hub.snapshot()).clone();
    snapshot.cursor.revision = Revision(
        snapshot
            .cursor
            .revision
            .0
            .checked_add(1)
            .ok_or(ErrorCode::ResourceExhausted)?,
    );
    snapshot.config_generation = generation;
    snapshot.outputs = outputs.clone();
    snapshot.sessions = sessions.clone();
    let id = RequestId::new("\u{0001}".repeat(MAX_OPAQUE_ID_BYTES)).expect("bounded ID");
    for result in [
        QueryResult::Status {
            snapshot: snapshot.clone(),
        },
        QueryResult::Resynced { snapshot },
    ] {
        let message = validate(Message::Reply {
            id: id.clone(),
            result,
        })
        .map_err(|_| ErrorCode::InvalidMessage)?;
        encode(&message).map_err(|_| ErrorCode::ResourceExhausted)?;
    }
    hub.publish(generation, outputs, sessions)
}

impl<B: Backend, C: wallpaperengine_runtime::MonotonicClock + Clone>
    Server<SettingsExecution<B, C>>
{
    pub fn notify_outputs_lost(&mut self) {
        self.control.execution.notify_outputs_lost();
    }
    pub fn notify_outputs_reconnected(&mut self) {
        self.control.execution.notify_outputs_reconnected();
    }
}
