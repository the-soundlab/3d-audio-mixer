# 3D Audio Mixer

[English version](README.md)

Ein Windows-Programm, das eine Audiodatei virtuell um deinen Kopf kreisen
lässt – in jeder Höhe über oder unter den Ohren, mit eigener klickfreier
binauraler Engine und echter Raumakustik. Geschrieben in Rust mit nativer
wxWidgets-Oberfläche (wxDragon); gerechnet wird alles auf deinem Rechner.

Barrierefreiheit gehört von Anfang an dazu: nur native
Windows-Steuerelemente, jedes mit zugänglichem Namen, Hinweise als
zugängliche Beschreibung, Werte als ganzer Text, Statusänderungen über den
fokussierten Knopf. 13 Sprachen: Deutsch, Englisch, Französisch, Spanisch,
Italienisch, Polnisch, Tschechisch, Isländisch, Russisch, Ukrainisch,
Japanisch, Chinesisch, Koreanisch (die Windows-Sprache wird automatisch
verwendet; alle außer Deutsch und Englisch sind maschinell übersetzt).

## Herunterladen und starten

Unter „Releases“ gibt es zwei Dateien:

- **Setup** (`3D-Audio-Mixer-Setup-<Version>.exe`): installiert nach
  `%LOCALAPPDATA%\Programs`, ohne Administratorrechte, mit Startmenü-Eintrag
  und Deinstallation. Es kann auch eine portable Version entpacken.
- **Portable Version** (`3D-Audio-Mixer-<Version>-portable.zip`): entpacken
  und `3D-Audio-Mixer.exe` starten. Die Einstellungen bleiben im Ordner.

Voraussetzung ist Windows mit 64 Bit. Die Dateien sind nicht signiert, deshalb
kann Windows beim ersten Start warnen („Der Computer wurde durch Windows
geschützt“): „Weitere Informationen“, dann „Trotzdem ausführen“. Mit der
Prüfsumme beim Release kannst du die Datei vorher prüfen.

## Bedienung

Audiodatei auswählen (oder auf das Programm ziehen), Bewegung, Richtung,
Geschwindigkeit, Entfernung und Höhe einstellen, auf Wunsch einen Raum, Mix
erzeugen, anhören und speichern: als WAV, MP3 oder OGG Vorbis oder für
Lautsprecher als 5.1, 7.1, 7.1.4 oder Ambisonics (AmbiX, 1. und 3. Ordnung).

Tasten:

- Strg+O: Datei öffnen
- Strg+M: Mix erzeugen (derselbe Knopf bricht ab)
- Strg+P: Abspielen/Pause
- Strg+Umschalt+P: Stopp
- Strg+S: Speichern
- F1: Anleitung
- Strg+E: Effektstärken
- Strg+K: Klang (Equalizer, Klangoptimierung)
- Strg+B: Lautsprecher-Emulation
- Strg+L: Quelle in Echtzeit bewegen (Steuerfläche)
- Strg+T: mit Kopfbewegung anhören
- Strg+F: HRTF-Profile suchen
- Strg+Umschalt+V: eigene Verläufe
- Strg+Umschalt+R: eigene Räume

Menüs auf Deutsch: Alt+D, W, P, E und H. Die ganze Anleitung und das
Änderungsprotokoll stehen auf Deutsch und Englisch im Menü Hilfe und in
`docs/`. Die Einstellungen liegen in
`%APPDATA%\3D Audio Mixer\settings.json` (portable Version: neben dem
Programm) und dürfen von Hand bearbeitet werden.

## Funktionen

- Kreisbewegung mit einstellbarer Richtung, Geschwindigkeit, Entfernung und
  Höhe; in Räumen bieten die Listen nur an, was Wände, Boden und Decke
  zulassen.
- Weitere Bewegungen: feste Position (auch „Mitte“), Pendel, Spirale,
  Achterbahn, Vorbeiflug, Kommen und Gehen, zufälliges Schweben und eigene
  Verläufe mit bis zu 32 Punkten.
- Räume mit echten Hallaufnahmen oder aus ihrer Geometrie berechnet, eigene
  Räume aus Größe, Nachhallzeit und Wandart, einstellbarer Doppler-Effekt und
  Hall.
- Equalizer (10 Bänder, 19 Voreinstellungen) und automatische
  Klangoptimierung, passend zu Datei und Raum; beides ist aus, bis du es
  einschaltest.
- HRTF-Profile: Standard, 20 SADIE-II-Profile, Import von SOFA-Dateien und
  Suche in 273 herunterladbaren Profilen von ARI und HUTUBS.
- Hörtest, der das HRTF-Profil vorschlägt, mit dem du am besten ortest.
- Steuerfläche: Quelle während der Wiedergabe mit Pfeiltasten oder Gamepad
  bewegen; der Screenreader sagt jede Position an, die Bewegung lässt sich
  exportieren oder als eigener Verlauf behalten.
- Verläufe live einspielen, auf Wunsch schon mit Raumklang.
- Mehrere Quellen in einem Mix, als Szene (`.m3dscene`) speicherbar.
- Head-Tracking mit der Webcam (Bilder bleiben im Arbeitsspeicher), mit
  OpenTrack oder den Pfeiltasten.
- Lautsprecher-Emulation: Der Mix klingt wie über ein Gerät abgespielt, etwa
  Bluetooth-Box, Smartphone oder Küchenradio, oder über deinen eigenen
  Frequenzgang.
- Lautsprecher-Mixe über Kopfhörer vorhören, Stapelverarbeitung, Teilen
  eigener Verläufe, Räume und Voreinstellungen (`.m3dshare`),
  Kopfhörer-Ausgleich aus AutoEq.
- Lautheit wie im Original (BS.1770), Limiter, höchstens −1 dBTP.

## Aufbau des Projekts

- `rust/engine/`: Audio-Engine und Testprogramm `mixer3d-cli`
- `rust/app/`: Oberfläche und Wiedergabe; Texte in `rust/app/lang/`
- `rust/installer/`: Setup, Deinstallation und Packwerkzeug
- `rust/facetrack/`: Kopfverfolgung mit der Webcam
- `rust/data/`: eingebettete HRTF-Antworten und Hallaufnahmen
- `rust/build.ps1`: Bauskript, siehe unten
- `profiles/`: SADIE-II-Profile mit ihrer Lizenz
- `docs/`: Anleitung und Änderungsprotokoll (Deutsch und Englisch)

## Selbst bauen

Nötig sind Rust (MSVC), Visual Studio mit C++ samt CMake und Ninja sowie LLVM
(libclang). Dann `rust\build.ps1` ausführen. Der Pfad zu Visual Studio steht
oben im Skript und muss zu deiner Installation passen. Beim ersten Bauen wird
der Quelltext von wxWidgets geladen, und es dauert mehrere Minuten. Mehr dazu
in [`rust/README.md`](rust/README.md).

## Lizenz

Copyright 2026 the-soundlab. Der Programmcode steht unter der Apache-Lizenz 2.0,
siehe [`LICENSE`](LICENSE). Wer das Programm oder eine veränderte Fassung
weitergibt, muss den Inhalt von [`NOTICE`](NOTICE) mitliefern und damit
the-soundlab als Urheber nennen.

**Das Gesamtpaket (Programm, Setup, Programmordner) darf nur
nicht-kommerziell weitergegeben werden.** Grund sind die eingebauten Webcam-Modelle
in `rust/facetrack/models`: Sie wurden mit Daten nur für nicht-kommerzielle
Nutzung trainiert, und auch die Webcam-Kopfverfolgung darf nur
nicht-kommerziell genutzt werden
([`webcam-models-LICENSE.txt`](webcam-models-LICENSE.txt)).

Die Hallaufnahmen stammen von OpenAIR (University of York) und Adventure Kid
(beide CC BY 4.0, bearbeitet) sowie Greg Hopkins (CC BY), siehe
[`reverb-ir-LICENSE.txt`](reverb-ir-LICENSE.txt).

Das Standard-HRTF-Profil kommt aus der Web Audio API (Bedingungen in
[`NOTICE`](NOTICE)). Die SADIE-II-Profile stehen unter Apache 2.0
(`profiles/LICENSE-SADIE-II.txt`), die Lizenzen der eingebauten Bibliotheken in
[`THIRD-PARTY-LICENSES.txt`](THIRD-PARTY-LICENSES.txt). Alle Einzelheiten
stehen in [`NOTICE`](NOTICE).
