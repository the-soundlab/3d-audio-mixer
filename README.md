# 3D Audio Mixer

[Deutsche Fassung](README.de.md)

A Windows program that spatializes an audio file so it circles virtually
around your head — at any height above or below the ears — with an own
click-free binaural engine and real room acoustics. Written in Rust with a
native wxWidgets interface (wxDragon); everything runs locally.

Built with accessibility as a first-class concern: only native Windows
controls, every control has an accessible name, hints are accessible descriptions, values are
spoken as full text, status changes are announced through the focused
button. 13 languages: German, English, French, Spanish, Italian, Polish,
Czech, Icelandic, Russian, Ukrainian, Japanese, Chinese, Korean (the
Windows language is used automatically; all but German and English are
machine translations).

## Usage

The releases offer a setup (`3D-Audio-Mixer-Setup-<version>.exe`) and a
portable version (`3D-Audio-Mixer-<version>-portable.zip`: unpack it and run
`3D-Audio-Mixer.exe`). They need 64-bit Windows and are not code-signed, so
Windows may warn at the first start ("More info", then "Run anyway"); check
the file with the SHA-256 checksum of the release.

The setup is one file with the program, the
licenses and the SADIE II profiles. It installs regularly (into
`%LOCALAPPDATA%\Programs`, no administrator rights, Start menu, entry under
Settings > Apps with uninstaller) or unpacks a portable version into one
folder (settings stay in that folder). `3D-Audio-Mixer.exe` alone also runs
without installation; keep the `profiles` folder next to it for the extra
HRTF profiles.

Choose an audio file (or drop it onto the program), choose a movement and
set direction, speed, distance and height, optionally a room, create the
mix, listen, save as WAV, MP3 or OGG Vorbis – or for loudspeakers as 5.1,
7.1, 7.1.4 or Ambisonics (AmbiX, 1st/3rd order).

Shortcuts: Ctrl+O open, Ctrl+M start mix (the same button cancels while
mixing), Ctrl+P play/pause, Ctrl+Shift+P stop, Ctrl+S save, F1 documentation.
Ctrl+E effect strengths, Ctrl+K sound (equalizer, sound optimization),
Ctrl+B loudspeaker emulation, Ctrl+L move the source in real time (control
area), Ctrl+T listen with head tracking, Ctrl+F find HRTF profiles,
Ctrl+Shift+V own paths, Ctrl+Shift+R own rooms. An Xbox compatible gamepad
plays, pauses and seeks in the main window too.
Menus: German Alt+D/W/P/E/H, English Alt+F/B/P/S/H. Full documentation and
changelog in German and English: Help menu or `docs/`.
Settings are remembered in `%APPDATA%\3D Audio Mixer\settings.json` (portable
version: next to the program); the file may be edited by hand, every entry
is explained in the documentation.

## Features

- 3D rotation with adjustable direction, speed, horizontal distance and
  height in metres; in rooms the lists only offer what walls, floor and
  ceiling allow.
- Further movements: fixed position (also "center": the same on both
  ears, like mono inside the head – or, with a height, straight above the
  head with each ear's real measurement from above where the profile has
  one), pendulum, spiral, roller coaster,
  fly-by, come and go, random floating, and own paths (up to 32 points
  with direction, distance, height and the way between them; as long as
  the audio or a fixed time, then stay, repeat or there and back). No
  source goes into the listener's body (below the ears it keeps 30 cm from
  the axis through the head).
- Adjustable effect strengths (Doppler effect, reverb), own rooms built
  from size, reverb time and wall character, own presets.
- Equalizer (10 bands, 19 presets, own presets) and an automatic sound
  optimization adapted to the audio file and the simulated room (tonal
  balance, reverb sound, clarity, loudness range, tone colour) – both off
  until switched on, both before the loudness stage, with a report of what
  they changed.
- Moving sources blend neighbouring HRTF directions aligned to a fraction
  of a sample (no treble cancellation, no "flanger" while moving).
- HRTF heights between the 15° rings blended time-aligned, below −45°
  extrapolated, generic-HRTF height correction tuned in listening tests,
  front/back enhancement, subtle head wobble above/below the head for
  moving sources (a fixed source stands really still).
- Real room acoustics: image-source early reflections (3rd order, moving
  with the source) plus late reverb (16 real recordings, 10 rooms
  synthesized from their geometry), level from diffuse-field theory.
- Loudness matched to the original (BS.1770), look-ahead limiter, −1 dBTP.
- HRTF profiles: built-in Standard (from the Web Audio API),
  20 SADIE II profiles (KU100, KEMAR, 18 people) and import of any SOFA
  file; per profile height correction, front/back enhancement and
  diffuse-field equalization (on for every profile except Standard, so
  HUTUBS/ARI no longer sound brighter than SADIE II). A search
  window over the installed and 273 downloadable ARI/HUTUBS profiles with
  filters (head size, height perception, database, dummy head or human,
  measured from above) and a search that forgives typing errors.
- Listening test that suggests the HRTF profile you localize best with
  (short noise bursts or an own sound from six clock positions, answered
  by clock position, or a height test: above / ear level / below), with a
  second round against the most similar downloadable ARI/HUTUBS profiles.
- Move the source in real time (control area): while the file plays, walk
  the source left/right, front/back and up/down through the selected room
  (even through your head) with the arrow keys and Page up/down or a gamepad
  (analog sticks, d-pad) - tap for
  a step, hold to glide; the screen reader announces each new position,
  walls and your body stop it; optionally the webcam keeps the source in
  place when you turn your head. The movement is recorded and can be
  exported as a mix or kept as an own path.
- Record a path live: move the source with the keyboard or an Xbox
  compatible gamepad while the file plays, optionally already with the
  room's reflections and reverb (partitioned convolution, no latency);
  the position is announced and the movement is saved with its timing as
  an own path.
- Several sources in one mix, each with its own movement, level and start;
  scenes (`.m3dscene`) save and reopen them with room, profile and the
  own paths and rooms they use.
- Head tracking: listen to the mix as third-order Ambisonics (MagLS
  binaural decoder from the selected HRTF profile) that stays in place
  when you turn your head - with the webcam (built in: OpenTrack's
  neuralnet models run with tract, pictures via Media Foundation, only in
  memory), with OpenTrack (UDP, localhost only) or the arrow keys.
- Preview loudspeaker mixes on headphones over virtual loudspeakers.
- Loudspeaker emulation: the mix sounds as if played by a device (Bluetooth
  speakers, smartphone, laptop, TV, kitchen radio, telephone, studio
  monitor, or own values for range, colour, housing, loudness and
  distortion, channels and radiation into the room) - or through your own
  frequency response, loaded from a text file (REW, FRD, CSV, AutoEq).
- Batch processing of many files; loudspeaker output (5.1, 7.1, 7.1.4 via
  VBAP) and Ambisonics (AmbiX, 1st and 3rd order) with the same movement
  and room.
- Share own paths, rooms and presets as `.m3dshare` files; headphone
  correction from any AutoEq measurement (import a file or search and
  download about 8,800 headphones).
- The setup can be code-signed by `rust/build.ps1`.
- Playback position slider in the main window (arrows 5 s, Page up/down
  30 s, Home/End), announced in minutes and seconds.
- Multi-core; a 3-minute mix with a cathedral takes about 8 seconds, the
  window stays responsive meanwhile.

## Project structure

```
3d-audio-mixer-installer.exe  setup (program, licenses, profiles in one file)
3D-Audio-Mixer.exe     the program
rust/engine/           audio engine + test tool mixer3d-cli
rust/app/              user interface, playback; rust/app/lang/ the texts
rust/installer/        the setup / uninstaller and its packer mixer3d-pack
rust/facetrack/        webcam head tracking (face models, camera capture)
rust/data/             embedded HRTF responses and reverb recordings
rust/build.ps1         build script (see rust/README.md)
profiles/              SADIE II HRTF profiles (.m3dhrtf) + their license
docs/                  documentation and changelog (de/en, shown in the program)
LICENSE, NOTICE        Apache License 2.0 and the attribution notice
THIRD-PARTY-LICENSES.txt  licences of the built-in libraries (rust/third_party_licenses.py)
reverb-ir-LICENSE.txt  attribution for the reverb recordings
webcam-models-LICENSE.txt  license of the webcam head tracking models
```

## Building

Needs Rust (MSVC), Visual Studio with C++ (incl. CMake and Ninja) and LLVM
(libclang). Run `rust\build.ps1`; the Visual Studio path at the top of the
script has to match your installation. The first build downloads the
wxWidgets sources and takes several minutes.

## License

Copyright 2026 the-soundlab. The program code is released under the Apache
License 2.0 — see [`LICENSE`](./LICENSE). **The complete package
(program, setup, program folder) may only be redistributed
non-commercially**, because the built-in webcam head tracking models were
trained on data for non-commercial use only (`rust/facetrack/models`).
Remove or replace them before any commercial redistribution. Details in [`NOTICE`](./NOTICE). Anyone redistributing it or a
modified version must include the contents of [`NOTICE`](./NOTICE) and
thereby credit the-soundlab as the author. The licences of the built-in
libraries are in [`THIRD-PARTY-LICENSES.txt`](./THIRD-PARTY-LICENSES.txt).
The reverb recordings come from OpenAIR (University of York) and Adventure
Kid (both CC BY 4.0, modified) and Greg Hopkins (CC BY), see
[`reverb-ir-LICENSE.txt`](./reverb-ir-LICENSE.txt). The Standard HRTF profile
comes from the Web Audio API (terms: [`NOTICE`](./NOTICE)). SADIE II profiles: Apache 2.0,
see `profiles/LICENSE-SADIE-II.txt`. The webcam head tracking models
(OpenTrack neuralnet tracker) were trained on data for non-commercial use
only, see [`webcam-models-LICENSE.txt`](./webcam-models-LICENSE.txt).
