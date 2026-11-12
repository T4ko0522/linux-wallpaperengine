globalThis.localStorage = globalThis.localStorage || {
  __data: Object.create(null),
  get(key) {
    key = String(key);
    return Object.prototype.hasOwnProperty.call(this.__data, key) ? this.__data[key] : null;
  },
  set(key, value) { this.__data[String(key)] = String(value); },
  remove(key) { delete this.__data[String(key)]; },
  clear() { this.__data = Object.create(null); }
};
globalThis.MediaPlaybackEvent = globalThis.MediaPlaybackEvent || {
  PLAYBACK_STOPPED: 0,
  PLAYBACK_PLAYING: 1,
  PLAYBACK_PAUSED: 2
};

// The renderer provides the clock before any wallpaper scripts are evaluated.
(function installClock(engine, readUnixTime, readElapsedTime) {
  const NativeDate = Date;
  const construct = Reflect.construct;
  const toDateString = Function.prototype.call.bind(NativeDate.prototype.toString);
  const SceneDate = new Proxy(NativeDate, {
    apply(target) {
      return toDateString(new target(readUnixTime()));
    },
    construct(target, args, newTarget) {
      return construct(target, args.length ? args : [readUnixTime()], newTarget);
    }
  });
  Object.defineProperty(NativeDate, "now", { value: readUnixTime });
  Object.defineProperty(NativeDate.prototype, "constructor", { value: SceneDate });
  globalThis.Date = SceneDate;

  // Timers use elapsed time. Changing the calendar clock cannot advance them.
  let elapsedMs = Math.round(readElapsedTime() * 1000);
  const observeElapsedTime = () => {
    elapsedMs = Math.max(elapsedMs, Math.round(readElapsedTime() * 1000));
    return elapsedMs;
  };

  const timers = new Set();
  const cancel = (timer) => {
    timers.delete(timer);
    timer.callback = null;
  };
  const schedule = (callback, delay, repeat) => {
    if (typeof callback !== "function") {
      throw new TypeError("Timer callback must be a function");
    }
    const milliseconds = Number(delay);
    const timer = {
      callback,
      repeat,
      start: observeElapsedTime(),
      delay: Number.isFinite(milliseconds) ? Math.max(0, Math.trunc(milliseconds)) : 0
    };
    timers.add(timer);
    return () => cancel(timer);
  };
  Object.defineProperties(engine, {
    setTimeout: {
      value(callback, delay = 0) { return schedule(callback, delay, false); },
      enumerable: true
    },
    setInterval: {
      value(callback, delay = 0) { return schedule(callback, delay, true); },
      enumerable: true
    }
  });

  return function tickTimers() {
    const now = observeElapsedTime();
    let failed = false;
    let firstError;
    // Snapshot the set so callbacks added during this tick wait for the next one.
    for (const timer of [...timers]) {
      if (!timer.callback || now - timer.start < timer.delay) {
        continue;
      }
      const callback = timer.callback;
      if (timer.repeat) {
        timer.start = now;
      } else {
        cancel(timer);
      }

      try {
        Reflect.apply(callback, null, []);
      } catch (error) {
        if (!failed) {
          failed = true;
          firstError = error;
        }
      }
    }
    if (failed) {
      throw firstError;
    }
  };
})
