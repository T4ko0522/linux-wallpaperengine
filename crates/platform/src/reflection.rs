use crate::Result;
use glow::{HasContext, NativeProgram};
use std::mem::size_of;
use wallpaperengine_resources::{Budget, Reservation};

const MAX_CONNECTIONS: usize = 16_384;
const MAX_NAME_BYTES: usize = 65_536;
const MAX_METADATA_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramStorage {
    Uniform,
    Attribute,
}

impl ProgramStorage {
    fn native_name(self) -> &'static str {
        match self {
            Self::Uniform => "uniform",
            Self::Attribute => "attribute",
        }
    }
}

/// Active driver connection. Array names retain the driver's exact spelling.
#[derive(Debug, PartialEq, Eq)]
pub struct ProgramConnection {
    pub storage: ProgramStorage,
    pub name: String,
    pub gl_type: u32,
    pub array_size: i32,
    pub location: i32,
}

/// A fragment output queried by its CPU artifact's declared name.
#[derive(Debug, PartialEq, Eq)]
pub struct FragmentOutput {
    pub name: String,
    pub location: i32,
}

/// Snapshot of a single linked program, taken on the preparation context.
#[derive(Debug)]
pub struct ProgramReflection {
    connections: Vec<ProgramConnection>,
    fragment_outputs: Vec<FragmentOutput>,
    /// The native ABI consumes only the uniform/attribute array. It takes the
    /// expected output names and locations from the conversion metadata.
    native_json: String,
    _charge: Reservation,
}

impl ProgramReflection {
    pub(crate) fn empty(budget: &Budget) -> Result<Self> {
        let charge = budget.reserve(2)?;
        Ok(Self {
            connections: vec![],
            fragment_outputs: vec![],
            native_json: "[]".into(),
            _charge: charge,
        })
    }

    pub fn connections(&self) -> &[ProgramConnection] {
        &self.connections
    }
    pub fn fragment_outputs(&self) -> &[FragmentOutput] {
        &self.fragment_outputs
    }
    pub fn native_json(&self) -> &str {
        &self.native_json
    }
    /// Bytes reserved in owned buffers, excluding allocator overhead and GL
    /// allocations.
    pub fn retained_bytes(&self) -> usize {
        self.native_json.capacity()
            + self.connections.capacity() * size_of::<ProgramConnection>()
            + self.fragment_outputs.capacity() * size_of::<FragmentOutput>()
            + self
                .connections
                .iter()
                .map(|c| c.name.capacity())
                .sum::<usize>()
            + self
                .fragment_outputs
                .iter()
                .map(|o| o.name.capacity())
                .sum::<usize>()
    }
}

/// Query the active interface and build the native ABI payload before handoff.
///
/// # Safety
/// The preparation context for this linked program must be current. The caller
/// must check GL errors and complete inter-context synchronization before
/// publishing the program and this snapshot together.
pub(crate) unsafe fn snapshot(
    gl: &glow::Context,
    program: NativeProgram,
    fragment_outputs: &[String],
    budget: &Budget,
    counters: &crate::gpu_cache::CompileCounters,
) -> Result<ProgramReflection> {
    // OpenGL 3.3 has name lookup, but no interface enumeration for outputs.
    if fragment_outputs.len() > MAX_CONNECTIONS {
        return Err("fragment output count exceeds reflection limit".into());
    }

    let mut queries = [(ProgramStorage::Uniform, 0usize, 0usize); 2];
    let mut total = 0usize;
    let mut reserved_names = 0usize;
    let mut scratch = 0usize;
    for (slot, (storage, count_parameter, name_parameter)) in queries.iter_mut().zip([
        (
            ProgramStorage::Uniform,
            glow::ACTIVE_UNIFORMS,
            glow::ACTIVE_UNIFORM_MAX_LENGTH,
        ),
        (
            ProgramStorage::Attribute,
            glow::ACTIVE_ATTRIBUTES,
            glow::ACTIVE_ATTRIBUTE_MAX_LENGTH,
        ),
    ]) {
        let count =
            usize::try_from(unsafe { gl.get_program_parameter_i32(program, count_parameter) })?;
        let max_length =
            usize::try_from(unsafe { gl.get_program_parameter_i32(program, name_parameter) })?;
        if count > MAX_CONNECTIONS - total
            || max_length > MAX_NAME_BYTES
            || (count != 0 && max_length == 0)
        {
            return Err("active GL interface exceeds reflection limit".into());
        }
        total += count;
        reserved_names = reserved_names
            .checked_add(count * max_length)
            .ok_or("reflection size overflow")?;
        scratch = scratch.max(max_length);
        *slot = (storage, count, max_length);
    }
    if reserved_names > MAX_METADATA_BYTES {
        return Err("GL reflection names exceed metadata limit".into());
    }
    let output_names = fragment_outputs.iter().try_fold(0usize, |n, name| {
        if name.is_empty() || name.len() > MAX_NAME_BYTES || name.contains('\0') {
            return Err("invalid fragment output name");
        }
        n.checked_add(name.len()).ok_or("reflection size overflow")
    })?;
    if reserved_names
        .checked_add(output_names)
        .is_none_or(|n| n > MAX_METADATA_BYTES)
    {
        return Err("GL reflection names exceed metadata limit".into());
    }
    // glow's active-name String is retained in the vector; location queries use
    // a temporary CString. Reserve that scratch as well, before either query.
    let scratch = scratch.max(fragment_outputs.iter().map(String::len).max().unwrap_or(0)) + 1;
    let scratch_charge = budget.reserve(scratch)?;
    let mut charge = budget.reserve(
        total * size_of::<ProgramConnection>()
            + fragment_outputs.len() * size_of::<FragmentOutput>()
            + reserved_names
            + output_names,
    )?;
    let mut connections = Vec::with_capacity(total);
    let mut name_bytes = 0;
    for (storage, count, _) in queries {
        for index in 0..count as u32 {
            counters
                .reflection_name_queries
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let (name, gl_type, array_size) = match storage {
                ProgramStorage::Uniform => {
                    let active = unsafe { gl.get_active_uniform(program, index) }
                        .ok_or("active GL uniform missing")?;
                    (active.name, active.utype, active.size)
                }
                ProgramStorage::Attribute => {
                    let active = unsafe { gl.get_active_attribute(program, index) }
                        .ok_or("active GL attribute missing")?;
                    (active.name, active.atype, active.size)
                }
            };
            account_name(&name, &mut name_bytes)?;
            if array_size <= 0 || gl_type == 0 {
                return Err("invalid active GL connection type or array size".into());
            }
            let location = unsafe {
                match storage {
                    ProgramStorage::Uniform => gl.get_uniform_location(program, &name).map(|l| l.0),
                    ProgramStorage::Attribute => gl.get_attrib_location(program, &name),
                }
            }
            .ok_or("active GL connection has no location supported by the native Scene ABI")?;
            // Retain glow's pre-reserved maximum-name allocation.
            connections.push(ProgramConnection {
                storage,
                name,
                gl_type,
                array_size,
                location: i32::try_from(location)?,
            });
        }
    }

    let mut outputs = Vec::with_capacity(fragment_outputs.len());
    for name in fragment_outputs {
        account_name(name, &mut name_bytes)?;
        counters
            .reflection_name_queries
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let location = unsafe { gl.get_frag_data_location(program, name) };
        if location < 0 {
            return Err("declared fragment output has no active GL location".into());
        }
        outputs.push(FragmentOutput {
            name: name.clone(),
            location,
        });
    }

    drop(scratch_charge);
    let json_bytes = native_json_len(&connections)?;
    charge.resize(
        charge
            .bytes()
            .checked_add(json_bytes)
            .ok_or("reflection size overflow")?,
    )?;
    let native_json = encode_native_json(&connections, json_bytes)?;
    let mut reflection = ProgramReflection {
        connections,
        fragment_outputs: outputs,
        native_json,
        _charge: charge,
    };
    reflection._charge.resize(reflection.retained_bytes())?;
    Ok(reflection)
}

fn account_name(name: &str, name_bytes: &mut usize) -> Result<()> {
    if name.is_empty() || name.len() > MAX_NAME_BYTES || name.as_bytes().contains(&0) {
        return Err("invalid GL reflection name".into());
    }
    *name_bytes += name.len();
    if *name_bytes > MAX_METADATA_BYTES {
        return Err("GL reflection names exceed metadata limit".into());
    }
    Ok(())
}

fn native_json_len(connections: &[ProgramConnection]) -> Result<usize> {
    struct Counter(usize);
    impl std::fmt::Write for Counter {
        fn write_str(&mut self, value: &str) -> std::fmt::Result {
            self.0 = self.0.checked_add(value.len()).ok_or(std::fmt::Error)?;
            Ok(())
        }
    }
    let mut count = Counter(0);
    write_native_json(&mut count, connections)?;
    if count.0 > MAX_METADATA_BYTES {
        return Err("GL reflection JSON exceeds metadata limit".into());
    }
    Ok(count.0)
}
fn encode_native_json(connections: &[ProgramConnection], length: usize) -> Result<String> {
    let mut json = String::with_capacity(length);
    write_native_json(&mut json, connections)?;
    Ok(json)
}
fn write_native_json(
    json: &mut impl std::fmt::Write,
    connections: &[ProgramConnection],
) -> std::fmt::Result {
    json.write_char('[')?;
    for (index, connection) in connections.iter().enumerate() {
        if index != 0 {
            json.write_char(',')?;
        }
        write!(
            json,
            r#"{{"storage":"{}","name":"#,
            connection.storage.native_name()
        )?;
        push_json_string(json, &connection.name)?;
        write!(
            json,
            r#","gl_type":{},"array_size":{},"location":{}}}"#,
            connection.gl_type, connection.array_size, connection.location
        )?;
    }
    json.write_char(']')
}

fn push_json_string(json: &mut impl std::fmt::Write, value: &str) -> std::fmt::Result {
    json.write_char('"')?;
    for ch in value.chars() {
        match ch {
            '"' => json.write_str(r#"\""#)?,
            '\\' => json.write_str(r#"\\"#)?,
            '\0'..='\u{1f}' => write!(json, r"\u{:04x}", u32::from(ch))?,
            _ => json.write_char(ch)?,
        }
    }
    json.write_char('"')?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_json_preserves_names_types_and_array_lengths() {
        let connections = [
            ProgramConnection {
                storage: ProgramStorage::Uniform,
                name: "lights[0].color".into(),
                gl_type: glow::FLOAT_VEC4,
                array_size: 3,
                location: 5,
            },
            ProgramConnection {
                storage: ProgramStorage::Attribute,
                name: "a\"\\\u{1f}é".into(),
                gl_type: glow::FLOAT_VEC2,
                array_size: 1,
                location: 0,
            },
        ];

        assert_eq!(
            encode_native_json(&connections, native_json_len(&connections).unwrap()).unwrap(),
            r#"[{"storage":"uniform","name":"lights[0].color","gl_type":35666,"array_size":3,"location":5},{"storage":"attribute","name":"a\"\\\u001fé","gl_type":35664,"array_size":1,"location":0}]"#
        );
    }
}
