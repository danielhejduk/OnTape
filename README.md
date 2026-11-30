# OnTape
A music player that simulates a real cassette player. Works on Linux & Android with other platforms coming soon. Supports mp3, ogg/opus, flac, wav, m4a/aac, aiff.
## Usage
### GUI
![OnTape running on Linux](images/linux.png)  
Import an album into the app and it automatically splits into cassettes, then you just play it as a normal cassette.
### CLI
Start `ontape-cli` and type the commands at its prompt (`help` lists them all).
- Import an album & list it
```
import ~/Music/Album
ls
```
- Playing an album
```
insert <id of the cassette>
play
```
## Building
The build needs the ALSA, GTK 4 (4.14+) and libadwaita (1.5+) development files, cmake and pkg-config.  
Debian or Ubuntu:
```
sudo apt install libasound2-dev libgtk-4-dev libadwaita-1-dev cmake pkg-config
```
```
cargo build --release --workspace
```
This builds `ontape-cli` and `ontape-gtk`.  
The Android app is in `android/`. It needs the Android SDK and NDK and the Rust Android targets.
## Why does this exists?
Music has become too boring, streaming subscriptions where you find a song and you can just stream it endlessly. I am bringing back the old way but without any physical media.
## TODO
- [X] Core
- [X] CLI tool
- [X] GTK4 app (Linux)
- [ ] Mixtapes
- [X] Android app
- [ ] MacOS/Windows support
