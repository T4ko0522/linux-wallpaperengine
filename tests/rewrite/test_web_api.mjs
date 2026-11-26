import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';

const source = fs.readFileSync(new URL('../../native/web-host/api.h', import.meta.url), 'utf8');
const script = source.match(/R"webapi\(([\s\S]*)\)webapi"/)[1];
const window = {requestAnimationFrame: callback => callback(0)};
vm.runInNewContext(script, {window, location: {protocol: 'wp:', host: 'root'}, console});
const audio = [];
window.wallpaperRegisterAudioListener(value => audio.push(value));
const titles = [];
window.wallpaperRegisterMediaPropertiesListener(value => titles.push(value.title));
const first = {audio: Array.from({length:128}, (_, i) => i / 128), media: {properties: {title:'first'}, playback: {state:1}}};
window.__wallpaperEngineDispatch(first);
window.__wallpaperEngineDispatch(first);
assert.equal(audio.length, 2);
assert.deepEqual(titles, ['first']);
const states = [];
window.wallpaperRegisterMediaPlaybackListener(value => states.push(value.state));
assert.deepEqual(states, [1]);
window.__wallpaperEngineDispatch({media: {properties: {title:'next'}, playback: {state:2}}});
assert.deepEqual(titles, ['first', 'next']);
assert.deepEqual(states, [1, 2]);
assert.equal(audio[0][63], 63 / 128);
assert.equal(audio[0][64], 0.5);
assert.equal(window.wallpaperMediaIntegration.PLAYBACK_PLAYING, 1);

await window.__wallpaperEngineReady();
