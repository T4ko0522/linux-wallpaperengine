# Sound objects
These are the simplest ones. They contain a simple list of sounds to play (one after another? needs to be confirmed) and simple information like volume, playmode, etc...

現行の [ObjectParser::parseSound](../../../src/WallpaperEngine/Data/Parsers/ObjectParser.cpp) が音声固有の項目として読み取るのは `sound` と `playbackmode`。以下の `volume`・`mintime`・`maxtime` は形式調査の記録であり、現行パーサーでは読み取らない。

## Specific json entries
- sound: An array of music files to play
- volume: The volume to play the music at. 0.0f - 1.0f
- mintime: The minimum delay between background rendering starting and sound starting
- maxtime: The maximum delay between background rendering starting and sound starting
- playbackmode: Whether the sound has to be looped or played oneshot...

## Editor json entries
- muteineditor: Whether the sound has to be muted by default