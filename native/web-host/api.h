#pragma once

namespace web_host {
// Installed in each main-frame context before the wallpaper's own scripts run.
inline constexpr auto api = R"webapi(
(() => {
    if (location.protocol !== 'wp:' || location.host !== 'root') return;
    const nextFrame = window.requestAnimationFrame.bind(window);
    const NativePromise = Promise;
    const alert = window.alert.bind(window);
    const enqueueMicrotask = window.queueMicrotask.bind(window);
    const canvas = HTMLCanvasElement.prototype;
    const nativeGetContext = canvas.getContext;
    const invoke = Reflect.apply;
    let failedCanvas = null;
    window.addEventListener('webglcontextcreationerror', event => {
        if (!event.isTrusted) return;
        failedCanvas = event.target;
        enqueueMicrotask(() => { failedCanvas = null; });
    }, true);
    canvas.getContext = function getContext(type) {
        const context = invoke(nativeGetContext, this, arguments);
        if (context && this === failedCanvas) failedCanvas = null;
        return context;
    };
    window.alert = function (...args) {
        // Keep the author's diagnostic when it follows a WebGL failure in
        // this task. Informational dialogs and attempts with a fallback can
        // still be suppressed as usual by the off-screen host.
        if (failedCanvas) return alert('\x1flwe-webgl-startup:' + String(args[0] ?? ''));
        return alert(...args);
    };
    Object.defineProperty(window, '__wallpaperEngineReady', {
        value: () => new NativePromise(resolve => {
            nextFrame(() => nextFrame(() => resolve()));
        })
    });
    const listeners = Object.create(null);
    const latest = Object.create(null);
    const emit = (name, value) => {
        const callback = listeners[name];
        if (typeof callback === 'function') {
            try { callback(JSON.parse(JSON.stringify(value))); } catch (error) { console.error(error); }
        }
    };
    const register = (name, callback) => {
        if (typeof callback !== 'function') throw new TypeError('Expected a listener function');
        listeners[name] = callback;
        if (name in latest) emit(name, latest[name]);
    };
    window.wallpaperRegisterAudioListener = callback => register('audio', callback);
    for (const [event, name] of Object.entries({
        Status: 'status', Properties: 'properties', Playback: 'playback', Timeline: 'timeline', Thumbnail: 'thumbnail'
    })) {
        window['wallpaperRegisterMedia' + event + 'Listener'] = callback => register(name, callback);
    }
    window.wallpaperMediaIntegration = Object.freeze({
        PLAYBACK_STOPPED: 0, PLAYBACK_PLAYING: 1, PLAYBACK_PAUSED: 2,
        playback: Object.freeze({STOPPED: 0, PLAYING: 1, PAUSED: 2})
    });
    Object.defineProperty(window, '__wallpaperEngineDispatch', {value: update => {
        if (Array.isArray(update.audio) && update.audio.length === 128) {
            latest.audio = update.audio;
            emit('audio', update.audio);
        }
        for (const [name, value] of Object.entries(update.media || {})) {
            if (JSON.stringify(latest[name]) !== JSON.stringify(value)) {
                latest[name] = value;
                emit(name, value);
            }
        }
    }});
})();
)webapi";
}
