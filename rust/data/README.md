# Embedded data and its licences

The files in this folder are third-party material, except `ir/metal.bin` and the
script that computes it. They are **not** covered by the Apache License 2.0 of
the program code. Details: [`NOTICE`](../../NOTICE).

| Files | Origin | Terms |
|---|---|---|
| `hrtf_rings.bin`, `bus_hrirs.bin` | Standard HRTF, from the Web Audio API (IRCAM Listen) | listed as CC BY 4.0, see [`NOTICE`](../../NOTICE) |
| `ir/plate.bin`, `ir/ambient.bin`, `ir/blackhole.bin` | EMT-140 plate, Greg Hopkins (via oramics/sampled) | Creative Commons Attribution, see [`reverb-ir-LICENSE.txt`](../../reverb-ir-LICENSE.txt) |
| `ir/metal.bin` | computed by [`make_metal_ir.py`](make_metal_ir.py), no recording | Apache License 2.0, part of the program |
| all other `ir/*.bin` | OpenAIR (University of York) and Adventure Kid, modified, list below | CC BY 4.0, see [`reverb-ir-LICENSE.txt`](../../reverb-ir-LICENSE.txt) |
| `headphones/*.wav` | AutoEq, Jaakko Pasanen | MIT, see [`LICENSE-AutoEq.txt`](headphones/LICENSE-AutoEq.txt) |

The reverb recordings were converted to 48 kHz and are stored as raw 32-bit
float (`u32` channels, `u32` length, then the channels one after the other).

## Recordings under CC BY 4.0

Modified for the program: two channels, cut to length, background noise
replaced by a decaying tail, reverb time, tone colour, stereo width and the
level of the first milliseconds adjusted.

| File | Recording | Source | Bytes |
|---|---|---|---|
| `ir/wohnzimmer.bin` | York Guildhall Council Chamber (Audiolab, University of York), `b-format/councilchamber_s1_r4_ir_1_96000.wav` | OpenAIR, [page](https://www.openair.hosted.york.ac.uk/?page_id=790) | 363,656 |
| `ir/studio.bin` | York Guildhall Council Chamber (Audiolab, University of York), `b-format/councilchamber_s1_r2_ir_1_96000.wav` | OpenAIR, [page](https://www.openair.hosted.york.ac.uk/?page_id=790) | 415,928 |
| `ir/wood.bin` | York Guildhall Council Chamber (Audiolab, University of York), `b-format/councilchamber_s1_r3_ir_1_96000.wav` | OpenAIR, [page](https://www.openair.hosted.york.ac.uk/?page_id=790) | 465,872 |
| `ir/badezimmer.bin` | Stairway, University of York (Audiolab, University of York; Simon Shelley), `stereo/stairwell_ortf.wav` | OpenAIR, [page](https://www.openair.hosted.york.ac.uk/?page_id=678) | 834,776 |
| `ir/booth.bin` | Genesis 6 Studio - Live Room Drum Set Up (OpenAIR, www.openairlib.net), `b-format/snare_ir.wav` | OpenAIR, [page](https://www.openair.hosted.york.ac.uk/?page_id=483) | 62,504 |
| `ir/drumroom.bin` | The Dixon Studio Theatre, University of York (Ben Lavin, Darren Robinson, Ya-Hsin Chou, University of York), `b-format/r1_rir_bformat.wav` | OpenAIR, [page](https://www.openair.hosted.york.ac.uk/?page_id=452) | 430,720 |
| `ir/club.bin` | The Dixon Studio Theatre, University of York (Ben Lavin, Darren Robinson, Ya-Hsin Chou, University of York), `b-format/r4_rir_bformat.wav` | OpenAIR, [page](https://www.openair.hosted.york.ac.uk/?page_id=452) | 482,120 |
| `ir/philharmonic.bin` | Jack Lyons Concert Hall, University of York (Audiolab, University of York; Alex Duffell, Aishwarya Sridhar, Zhong Li), `b-format/rir_jack_lyons_lp1_96k.wav` | OpenAIR, [page](https://www.openair.hosted.york.ac.uk/?page_id=571) | 771,432 |
| `ir/cathedral.bin` | York Minster (Audiolab, University of York; Damian T. Murphy), `stereo/minster1_000_ortf_48k.wav` | OpenAIR, [page](https://www.openair.hosted.york.ac.uk/?page_id=797) | 3,066,720 |
| `ir/volkspark.bin` | St. Paul's Cathedral (OpenAIR, www.openairlib.net), `ms-stereo/msstereo_P4_-_S_Choir_R_Choir_Average.wav` | OpenAIR, [page](https://www.openair.hosted.york.ac.uk/?page_id=1516) | 1,537,192 |
| `ir/grossehalle.bin` | Sports Centre, University of York (Audiolab, University of York), `b-format/sportscentre_wxyz.wav` | OpenAIR, [page](https://www.openair.hosted.york.ac.uk/?page_id=665) | 1,537,312 |
| `ir/tiefgarage.bin` | Sports Centre, University of York (Audiolab, University of York), `stereo/sportscentre_ortf.wav` | OpenAIR, [page](https://www.openair.hosted.york.ac.uk/?page_id=665) | 1,431,192 |
| `ir/spring.bin` | AKIR Dual Springer 05 and 07 (Adventure Kid); above 5 kHz Dixon Studio Theatre `b-format/r2_rir_bformat.wav` | [AKRT](https://www.adventurekid.se/akrt/free-reverb-impulse-responses/), OpenAIR | 763,088 |

Other third-party data outside this folder: the webcam models in
`rust/facetrack/models` (non-commercial use only, see `LICENSE.txt` there), the
SADIE II profiles in `profiles` (Apache 2.0) and the figures in `rust/app/data`
(ARI: CC BY-SA 3.0, HUTUBS: CC BY 4.0).
