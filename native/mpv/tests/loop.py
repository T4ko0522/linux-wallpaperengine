"""Check real decoder loop ordering without sending audio to a speaker."""
import argparse
import array
import hashlib
import json
import math
import subprocess
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--mpv', type=Path, required=True)
parser.add_argument('--audio-codec', choices=['pcm_s16le', 'aac'], default='pcm_s16le')
parser.add_argument('output', type=Path)
args = parser.parse_args()
root = args.output.resolve()
root.mkdir(parents=True, exist_ok=False)
mpv = args.mpv.resolve()
clip = root / ('clip.mp4' if args.audio_codec == 'aac' else 'clip.mkv')
subprocess.run([
    'ffmpeg', '-v', 'error', '-f', 'lavfi', '-i',
    'testsrc2=size=64x64:rate=30:duration=2', '-f', 'lavfi', '-i',
    'sine=frequency=800:sample_rate=48000:duration=2', '-ac', '2',
    '-c:v', 'libx264', '-bf', '3', '-g', '60', '-pix_fmt', 'yuv420p',
    '-c:a', args.audio_codec, str(clip),
], check=True, timeout=30)

results = []
for name, loop, length, start in [
    ('once', 'no', None, None),
    ('repeat', 'yes', 6, None),
    ('seek', 'yes', 2, 2.5),
]:
    output = root / name
    output.mkdir()
    command = [
        str(mpv), '--no-config', '--load-scripts=no', '--terminal=no',
        '--vo=image', '--vo-image-format=png', f'--vo-image-outdir={output}',
        '--ao=pcm', f'--ao-pcm-file={output / "audio.pcm"}',
        '--ao-pcm-waveheader=no', '--audio-format=float',
        '--audio-channels=stereo', '--audio-samplerate=48000', '--untimed',
        f'--demuxer-lwe-loop={loop}', '--loop-file=no',
    ]
    if length is not None:
        command.append(f'--length={length}')
    if start is not None:
        command.append(f'--start={start}')
    command.append(str(clip))
    with (output / 'log.txt').open('w') as log:
        subprocess.run(command, check=True, timeout=30, stdout=log, stderr=log)
    hashes = [hashlib.sha256(p.read_bytes()).hexdigest()
              for p in sorted(output.glob('*.png'))]
    results.append({'name': name, 'frame_count': len(hashes),
                    'image_hashes': hashes,
                    'pcm_bytes': (output / 'audio.pcm').stat().st_size})

once, repeat, seek = results
assert once['frame_count'] == 60
assert repeat['image_hashes'] == once['image_hashes'] * 3
assert seek['image_hashes'] == once['image_hashes'][15:] + once['image_hashes'][:15]
reference = (root / 'once/audio.pcm').read_bytes()
actual = (root / 'repeat/audio.pcm').read_bytes()
period = 96000 * 8  # declared 2s, 48kHz stereo float32
# AAC's final coded packet can extend past the container's declared period.
assert period <= len(reference) <= period + (1024 * 8 if args.audio_codec == 'aac' else 0)
# Explicit --length clips at its sample boundary; only the final frame may trim.
assert 3 * period - 8 <= len(actual) <= 3 * period
assert actual[:period] == reference[:period]
errors = []
if args.audio_codec == 'pcm_s16le':
    assert actual == (reference * 3)[:len(actual)]
else:
    # AAC PNS noise can differ after a codec flush. A one-sample shift of the
    # 800Hz carrier exceeds this 1% normalized RMS bound.
    samples = array.array('f')
    samples.frombytes(actual)
    first = samples[:period // 4:2]
    rms = math.sqrt(sum(v * v for v in first) / len(first))
    for cycle in (1, 2):
        current = samples[cycle * period // 4:(cycle + 1) * period // 4:2]
        error = math.sqrt(sum((v - first[i]) ** 2 for i, v in enumerate(current)) / len(current))
        errors.append(error / rms)
        assert error / rms < .01

(root / 'results.json').write_text(json.dumps({
    'scope': 'native decoded image order and PCM sample axis, not physical AV',
    'audio_codec': args.audio_codec, 'aac_normalized_rms_errors': errors,
    'results': results,
}, indent=2) + '\n')
print('PASS B-frame loop/seek image order and PCM cycle contract')
