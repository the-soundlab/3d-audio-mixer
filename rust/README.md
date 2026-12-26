# 3D Audio Mixer – Quelltext (Rust + wxWidgets)

Quelltext des 3D Audio Mixers: Klangberechnung, Oberfläche und Installer.

## Aufbau

- `engine/` – Audio-Engine (Bibliothek) und Testprogramm `mixer3d-cli`
  - `hrtf.rs` Ohrdaten, Vorne/Hinten-Verstärkung, Höhenkorrektur
  - `binaural.rs` bewegte Quelle (Laufzeit + Filter)
  - `room.rs` Wandreflexionen (Spiegelquellen), `reverb.rs` Nachhall
  - `loudness.rs` Lautheit, Limiter, True Peak; `mix.rs` der ganze Mix
    (auch mehrere Quellen: `render_scene`)
  - `speakers.rs` Ausgabe für Lautsprecher (5.1, 7.1, 7.1.4 per VBAP) und
    Ambisonics (AmbiX, 1. und 3. Ordnung) mit derselben Bewegung und
    demselben Raum
  - `live.rs` Echtzeit-Wiedergabe beim Live-Einspielen eines Verlaufs
    (auch „Mitte“ und Raumklang: `LiveRoom`, 12 Richtungen)
  - `convolver.rs` partitionierte Faltung mit Überblendung beim
    Filterwechsel (Live-Raum, Head-Tracking)
  - `virtualize.rs` virtuelle Lautsprecher (Lautsprecher-Mix über
    Kopfhörer), binauraler Ambisonics-Decoder (MagLS, 240 Richtungen,
    Diffusfeld-EQ), Drehung der Ambisonics-Felder und `TrackedRenderer`
    fürs Head-Tracking
  - `headphone.rs` Kopfhörer-Ausgleich (eingebaute und AutoEq-Dateien)
  - `decode.rs` (symphonia, rubato) / `encode.rs` (WAV, MP3/LAME, OGG
    Vorbis, mehrkanaliges 24-Bit-WAV)
- `app/` – Oberfläche mit wxDragon (native Windows-Steuerelemente, für
  Screenreader beschriftet), Wiedergabe über WASAPI (cpal)
  - `lang/*.lang` alle Texte, eine Datei je Sprache (13 Sprachen);
    `cargo test -p mixer3d` prüft Vollständigkeit und Alt-Buchstaben
  - eigene Fenster in `src/ui/`: `editors.rs` (eigene Verläufe/Räume),
    `batch.rs` (Stapelverarbeitung), `live.rs` (Verlauf live einspielen,
    Gamepad über XInput), `hearing.rs` (Hörtest), `share.rs` (Teilen,
    `.m3dshare`), `autoeq.rs` (AutoEq importieren/suchen), `update.rs`
    (Update-Prüfung, abgeschaltet), `scene.rs` (Szenen, `.m3dscene`), `tracking.rs`
    (Mit Kopfbewegung anhören)
  - `src/tracking.rs` Empfang der Kopfdrehung von OpenTrack (UDP,
    nur 127.0.0.1)
- `installer/` – der Installer `3d-audio-mixer-installer.exe` (Assistent,
  stille Installation, Deinstallation als `Uninstall.exe`) und das
  Packwerkzeug `mixer3d-pack`, das Programm, Lizenzen und Profile
  komprimiert an den Installer anhängt (Format siehe `payload.rs`)
- `data/` – ins Programm eingebettete Daten: das Standard-HRTF-Profil aus
  der Web Audio API für die Höhen −45…+45°, die 18 Reflexionsrichtungen, die 16 Hallaufnahmen
  (48 kHz). Es sind fremde Daten mit eigenen Bedingungen, siehe
  `data/README.md` und `../NOTICE`.

## HRTF-Profile

`engine/src/profile.rs`: Standard (eingebaut, wie oben) oder `.m3dhrtf`-Profile,
die aus SOFA-Dateien umgerechnet werden (`mixer3d-cli convert-sofa`, im
Programm „Profil importieren“). Mitgeliefert in `../profiles/`: SADIE II
(University of York, Apache 2.0), siehe `../profiles/LICENSE-SADIE-II.txt`.
Dokumentation und Changelog (deutsch/englisch) liegen in `../docs/` und sind
ins Programm eingebettet.

## Bauen

`build.ps1` ausführen (braucht Rust/MSVC, Visual Studio mit C++, LLVM).
Das Programm landet als `3D-Audio-Mixer.exe` im Projektordner (läuft auch
ohne Installation), daneben der Installer `3d-audio-mixer-installer.exe`,
der alles in einer Datei enthält. Die Version steht in `app/Cargo.toml`
und `installer/Cargo.toml` (beide gleich halten; der Installer übernimmt
seine eigene).

Signieren (gegen die SmartScreen-Warnung): vor `build.ps1`
`$env:MIXER3D_SIGN_PFX` (+ `MIXER3D_SIGN_PASSWORD`) oder
`$env:MIXER3D_SIGN_THUMBPRINT` setzen, optional `MIXER3D_SIGN_TIMESTAMP`.
Dann werden Programm und Installer mit signtool signiert.

Die Update-Prüfung ist seit 1.13.1 abgeschaltet (Cargo-Feature `update`). Nur
wenn `MIXER3D_UPDATE_URL` gesetzt ist, baut `build.ps1` sie ein und schreibt
`3d-audio-mixer-update.json`; die Schritte stehen in
`app/src/ui/update-texts.txt`.

Installer testen, ohne das System zu verändern: `MIXER3D_INSTALLER_TEST=<Ordner>`
setzen – Desktop, Startmenü, %APPDATA%, %LOCALAPPDATA% und der Apps-Eintrag
(`registry.json`) landen dann in diesem Ordner, „jetzt starten“ schreibt nur
`started.txt`.

## Bedienung (Tastatur)

Strg+O Datei öffnen, Strg+M Mix erzeugen (während des Mixes bricht derselbe
Knopf ab), Strg+P Abspielen/Pause, Strg+Umschalt+P Stopp, Strg+S Speichern,
F1 Anleitung, Strg+E Effektstärken, Strg+Umschalt+V eigene Verläufe,
Strg+Umschalt+R eigene Räume. Eine Audiodatei kann auch auf das Programm
gezogen oder über „Öffnen mit“ geöffnet werden. Einstellungen:
`%APPDATA%\3D Audio Mixer\settings.json`, in der portablen Version (eine
`settings.json` neben dem Programm) neben dem Programm.
