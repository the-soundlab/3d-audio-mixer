//! Command line tool for testing the engine.
//!
//!   mixer3d-cli render <input> <output.f32|.wav|.mp3|.ogg> [--speed s] [--distance m]
//!       [--height m] [--ccw] [--preset key] [--mono]
//!       [--profile file.m3dhrtf] [--height-correction on|off] [--front-back x]
//!       [--diffuse-field on|off]   (diffuse-field equalization; default on, off for Standard)
//!       [--shape circle|fixed|pendulum|spiral|coaster|flyby|approach|wander] [--angle deg|centre]
//!       [--headphone sennheiser-hd400s] [--doppler share] [--reverb-gain dB]
//!       [--room width,length,height,rt60[,hfHz[,scatter]]]       (own room, instead of --preset)
//!       [--path "angle:distance:height[:route];..." [--path-duration s|audio]
//!        [--path-after stay|repeat|pingpong]]                     (own path; route shortest|cw|ccw|straight;
//!                                                                  angle "c" = the middle of the head)
//!       [--timed-path "seconds:angle:distance:height;..."]       (recorded path: times instead of routes)
//!       [--autoeq file.txt]                                        (AutoEq ParametricEQ/GraphicEQ file)
//!       [--output binaural|5.1|7.1|7.1.4|foa|hoa3]                  (.wav: 24-bit multichannel)
//!       [--virtual]                      (with --output: played over virtual loudspeakers, stereo)
//!       [--add "file:gain_dB:start_s:shape:angle:distance:height"]  (more sources, repeatable)
//!       [--eq "g31,g63,g125,g250,g500,g1k,g2k,g4k,g8k,g16k"]          (equalizer, dB)
//!       [--auto "file,room,clarity,dynamics[,character[,speech]]"]     (sound optimization, strengths 0..1,
//!                                                                  character dB/octave; prints what it did)
//!       [--speaker device|"low,boost,high,character,body,volume,channels,radiation"]
//!                                        (played through a device: bluetooth-small, bluetooth-large, bluetooth-mini, smartphone,
//!                                         laptop, tv, kitchen-radio, telephone, studio-monitor)
//!       [--speaker-curve file.txt]       (own frequency response: frequency and dB per line, REW, AutoEq; with --speaker
//!                                         that device's volume, channels and radiation, else clean, mono, forward)
//!   mixer3d-cli hrir <elevationDeg> <output.json> [--profile file.m3dhrtf]
//!   mixer3d-cli sofa-info <file.sofa>
//!   mixer3d-cli live <input> <out.f32> [--angle deg|centre] [--distance m] [--height m] [--preset key]
//!       (the live recording's real-time renderer with a fixed position, room optional)
//!   mixer3d-cli hoa-check <order> [--profile file.m3dhrtf]   (decoded HRTF vs. the profile's, dB per third octave)
//!   mixer3d-cli convert-sofa <file.sofa> <out.m3dhrtf> --name n [--source s] [--license l]
//!
//! .f32 output: u32 channels, u32 length, planar f32 (little endian).

use engine::decode::decode_file;
use engine::mix::{render_scene, render_scene_report, MixParams, Output, SceneSource};
use engine::path::{AfterEnd, CustomPath, Route, Shape, Waypoint};
use engine::profile::{HrtfChoice, HrtfProfile, ProfileInfo, ProfileSettings};
use engine::{encode, hrtf, presets};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("render") => render(&args[2..]),
        Some("hrir") => hrir(&args[2..]),
        Some("sofa-info") => sofa_info(&args[2..]),
        Some("traits") => {
            let c = choice(&args[2..]);
            println!("{:?}", c.profile.compute_traits());
        }
        Some("convert-sofa") => convert_sofa(&args[2..]),
        Some("live") => live(&args[2..]),
        Some("hoa-check") => {
            let order = args.get(2).and_then(|o| o.parse().ok()).unwrap_or(3);
            let dirs = [(0.0, 0.0), (30.0, 0.0), (60.0, 0.0), (90.0, 0.0), (135.0, 0.0), (180.0, 0.0), (270.0, 0.0), (0.0, 30.0), (90.0, -30.0)];
            for line in engine::virtualize::decoder_check(&choice(&args[2..]), order, 48000, &dirs) {
                println!("{line}");
            }
        }
        _ => {
            eprintln!("usage: mixer3d-cli render|hrir|sofa-info|convert-sofa ... (see source)");
            std::process::exit(2);
        }
    }
}

fn opt(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn choice(args: &[String]) -> HrtfChoice {
    let profile = match opt(args, "--profile") {
        Some(p) => {
            let path = Path::new(&p);
            let id = path.file_stem().unwrap().to_string_lossy().to_string();
            Arc::new(HrtfProfile::load(path, &id).expect("profile"))
        }
        None => HrtfProfile::standard(),
    };
    let mut settings = ProfileSettings::default_for(&profile.id);
    if let Some(v) = opt(args, "--height-correction") {
        settings.height_correction = v == "on";
    }
    if let Some(v) = opt(args, "--front-back") {
        settings.front_back = v.parse().unwrap();
    }
    if let Some(v) = opt(args, "--diffuse-field") {
        settings.diffuse_field = v == "on";
    }
    HrtfChoice::new(profile, settings)
}

fn render(args: &[String]) {
    let input = Path::new(&args[0]);
    let output_path = Path::new(&args[1]);
    let t0 = Instant::now();
    let buffer = decode_file(input).expect("decode");
    let t_decode = t0.elapsed();
    let room = opt(args, "--room").map(|v| {
        let n: Vec<f64> = v.split(',').map(|x| x.trim().parse().expect("--room number")).collect();
        presets::CustomRoom {
            width: n[0],
            length: n[1],
            height: n[2],
            rt60: n[3],
            hf_hz: n.get(4).copied().unwrap_or(7000.0),
            scatter: n.get(5).copied().unwrap_or(0.4),
        }
    });
    if let Some(r) = &room {
        eprintln!("own room: effective rt60 {:.2} s, reflect {:?}", r.effective_rt60(), r.room().reflect);
    }
    let custom_path = opt(args, "--path").map(|v| {
        let points = v
            .split(';')
            .filter(|p| !p.trim().is_empty())
            .map(|p| {
                let f: Vec<&str> = p.split(':').map(str::trim).collect();
                Waypoint {
                    angle_deg: if is_centre(f[0]) { 0.0 } else { f[0].parse().expect("angle") },
                    distance: f[1].parse().expect("distance"),
                    height: f[2].parse().expect("height"),
                    route: f.get(3).map_or(Route::Shortest, |r| Route::from_key(r).expect("route")),
                    time: None,
                    centre: is_centre(f[0]),
                }
            })
            .collect();
        let duration = opt(args, "--path-duration").filter(|d| d != "audio").map(|d| d.parse().expect("duration"));
        let after = opt(args, "--path-after").map_or(AfterEnd::Stay, |a| AfterEnd::from_key(&a).expect("after"));
        Arc::new(CustomPath::new(points, duration, after))
    });
    let custom_path = custom_path.or_else(|| {
        opt(args, "--timed-path").map(|v| {
            let points = v
                .split(';')
                .filter(|p| !p.trim().is_empty())
                .map(|p| {
                    let raw: Vec<&str> = p.split(':').map(str::trim).collect();
                    let centre = is_centre(raw[1]);
                    let f: Vec<f64> =
                        raw.iter().map(|x| if is_centre(x) { 0.0 } else { x.parse().expect("timed point") }).collect();
                    Waypoint { angle_deg: f[1], distance: f[2], height: f[3], route: Route::Shortest, time: Some(f[0]), centre }
                })
                .collect::<Vec<_>>();
            let recorded = points.last().and_then(|p| p.time).unwrap_or(1.0);
            let duration = match opt(args, "--path-duration").as_deref() {
                Some("audio") => None,
                Some(d) => Some(d.parse().expect("duration")),
                None => Some(recorded),
            };
            let after = opt(args, "--path-after").map_or(AfterEnd::Stay, |a| AfterEnd::from_key(&a).expect("after"));
            Arc::new(CustomPath::new(points, duration, after))
        })
    });
    let mut params = MixParams::new(choice(args));
    params.speed = opt(args, "--speed").map_or(10.0, |v| v.parse().unwrap());
    params.distance = opt(args, "--distance").map_or(1.0, |v| v.parse().unwrap());
    params.height = opt(args, "--height").map_or(0.0, |v| v.parse().unwrap());
    params.clockwise = !args.iter().any(|a| a == "--ccw");
    params.reverb = match room {
        Some(r) => Some(r.preset()),
        None => opt(args, "--preset").map(|k| *presets::find(&k).expect("unknown preset")),
    };
    params.mono_downmix = args.iter().any(|a| a == "--mono");
    params.shape = opt(args, "--shape").map_or(Shape::Circle, |k| Shape::from_key(&k).expect("unknown shape"));
    if custom_path.is_some() {
        params.shape = Shape::Custom;
    }
    params.custom_path = custom_path;
    let angle = opt(args, "--angle");
    params.centre = angle.as_deref().is_some_and(is_centre);
    params.angle_deg = angle.filter(|v| !is_centre(v)).map_or(0.0, |v| v.parse().unwrap());
    params.headphone = opt(args, "--headphone").map(|k| {
        engine::headphone::Correction::builtin(engine::headphone::find(&k).expect("unknown headphone"))
    });
    if let Some(file) = opt(args, "--autoeq") {
        let text = std::fs::read_to_string(&file).expect("read autoeq file");
        let spec = engine::headphone::parse_autoeq(&text).expect("autoeq");
        eprintln!("autoeq: {} filters, {} graphic points", spec.filters.len(), spec.graphic.len());
        params.headphone = Some(engine::headphone::Correction::from_spec(&file, &spec, 48000));
    }
    let output = match opt(args, "--output").as_deref() {
        None | Some("binaural") => Output::Binaural,
        Some(k) => Output::Speakers(engine::speakers::Layout::from_key(k).expect("unknown output")),
    };
    if let Some(d) = opt(args, "--doppler") {
        params.doppler = d.parse().expect("--doppler");
    }
    if let Some(g) = opt(args, "--reverb-gain") {
        params.reverb_gain_db = g.parse().expect("--reverb-gain");
    }
    if let Some(v) = opt(args, "--eq") {
        let g: Vec<f64> = v.split(',').map(|x| x.trim().parse().expect("--eq number")).collect();
        params.tone.eq = Some(g.try_into().expect("--eq needs 10 values"));
    }
    if let Some(v) = opt(args, "--auto") {
        let f: Vec<&str> = v.split(',').map(str::trim).collect();
        let n = |i: usize| f.get(i).map_or(0.0, |x| x.parse::<f64>().expect("--auto number"));
        params.tone.auto = Some(engine::tone::AutoTone {
            file: n(0),
            room: n(1),
            clarity: n(2),
            dynamics: n(3),
            character: n(4),
            speech: f.get(5).is_some_and(|s| *s == "speech" || *s == "1"),
        });
    }
    if let Some(v) = opt(args, "--speaker") {
        params.speaker = Some(engine::speaker::parse(&v).unwrap_or_else(|e| panic!("--speaker: {e}")));
    }
    if let Some(file) = opt(args, "--speaker-curve") {
        let bytes = std::fs::read(&file).expect("read --speaker-curve file");
        let curve = engine::speaker::parse_response(&bytes).unwrap_or_else(|e| panic!("--speaker-curve: {e:?}"));
        let low = engine::speaker::response_low(&curve.points);
        eprintln!(
            "speaker curve: {:?}, {} pairs read, {} points {:.1}-{:.0} Hz, lowest note {:.0} Hz, {} lines skipped, {} outside",
            curve.format,
            curve.pairs,
            curve.points.len(),
            curve.points[0].0,
            curve.points[curve.points.len() - 1].0,
            low,
            curve.skipped,
            curve.outside
        );
        let base = engine::speaker::Speaker::from_response(curve.points);
        params.speaker = Some(match params.speaker.take() {
            Some(s) => engine::speaker::Speaker { response: base.response, ..s },
            None => base,
        });
    }
    let mut sources = vec![SceneSource { buffer: Arc::new(buffer.clone()), params: params.clone(), gain_db: 0.0, start: 0.0 }];
    for (i, a) in args.iter().enumerate() {
        if a != "--add" {
            continue;
        }
        let f: Vec<&str> = args[i + 1].split(':').collect();
        // (a drive letter "C:" belongs to the file name)
        let (file, rest) = if f.len() > 7 { (format!("{}:{}", f[0], f[1]), &f[2..]) } else { (f[0].to_string(), &f[1..]) };
        let mut p = params.clone();
        p.shape = Shape::from_key(rest[2]).expect("shape");
        p.custom_path = None;
        p.centre = is_centre(rest[3]);
        p.angle_deg = if p.centre { 0.0 } else { rest[3].parse().expect("angle") };
        p.distance = rest[4].parse().expect("distance");
        p.height = rest[5].parse().expect("height");
        sources.push(SceneSource {
            buffer: Arc::new(decode_file(Path::new(&file)).expect("decode added source")),
            params: p,
            gain_db: rest[0].parse().expect("gain"),
            start: rest[1].parse().expect("start"),
        });
    }
    let t1 = Instant::now();
    let (mut mix, report) = render_scene_report(&sources, output, &|_, _| {});
    if let Some(r) = &report {
        let bands = |b: &[engine::tone::BandChange]| {
            b.iter().map(|c| format!("{:.0} Hz {:+.1}/{:+.1}", c.hz, c.measured_db, c.applied_db)).collect::<Vec<_>>().join(", ")
        };
        eprintln!("tone: eq {}, character {:+.2} dB/oct, speech {}", r.eq, r.character, r.speech);
        if !r.file.is_empty() {
            eprintln!("tone file (measured/applied dB): {}", bands(&r.file));
        }
        if let Some(room) = &r.room {
            eprintln!("tone room: reverb {:+.1} dB vs direct, ducking {:.1} dB", room.reverb_db, room.duck_db);
            if !room.bands.is_empty() {
                eprintln!("tone room (excess/applied dB): {}", bands(&room.bands));
            }
        }
        if let Some((before, after)) = r.dynamics {
            eprintln!("tone dynamics: LRA {before:.1} -> {after:.1} LU");
        }
    }
    if let (Output::Speakers(layout), true) = (output, args.iter().any(|a| a == "--virtual")) {
        let reference = render_scene(&sources, Output::Binaural, &|_, _| {});
        let filters = engine::virtualize::filters_for(layout, &params.hrtf, mix.sample_rate);
        mix = engine::virtualize::virtualize(&mix, &filters, Some(&reference));
    }
    let t_mix = t1.elapsed();
    let output_layout = match output_kind(args) {
        Some(l) => l,
        None => engine::speakers::Layout::Surround51,
    };
    let bytes = match output_path.extension().and_then(|e| e.to_str()) {
        Some("wav") if mix.num_channels() > 2 => encode::encode_wav_multichannel(&mix, output_layout.channel_mask(), None),
        Some("wav") => encode::encode_wav(&mix, None),
        Some("mp3") => encode::encode_mp3(&mix, None).expect("mp3"),
        Some("ogg") => encode::encode_ogg(&mix, None).expect("ogg"),
        _ => {
            let mut out = Vec::new();
            out.extend_from_slice(&(mix.num_channels() as u32).to_le_bytes());
            out.extend_from_slice(&(mix.len() as u32).to_le_bytes());
            for ch in &mix.channels {
                for v in ch {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
            out
        }
    };
    std::fs::write(output_path, bytes).expect("write");
    println!(
        "{{\"decodeMs\":{},\"mixMs\":{},\"length\":{},\"seconds\":{:.2}}}",
        t_decode.as_millis(),
        t_mix.as_millis(),
        mix.len(),
        buffer.duration()
    );
}

/// "c" / "centre": the middle of the head instead of a direction.
fn is_centre(v: &str) -> bool {
    matches!(v, "c" | "centre" | "center")
}

fn output_kind(args: &[String]) -> Option<engine::speakers::Layout> {
    opt(args, "--output").and_then(|k| engine::speakers::Layout::from_key(&k))
}

fn hrir(args: &[String]) {
    let deg: f64 = args[0].parse().unwrap();
    let c = choice(args);
    let set = hrtf::get_hrir_set(&c.profile, 48000, deg.to_radians(), c.settings.front_back);
    let mut s = String::from("{");
    s += &format!("\"length\":{},\"latency\":{},", set.length, set.latency);
    s += &format!("\"delays\":[{:?},{:?}],", set.delays[0], set.delays[1]);
    let f = |ear: usize| set.filters[ear].iter().map(|v| format!("{v:?}")).collect::<Vec<_>>().join(",");
    s += &format!("\"filters\":[[{}],[{}]]}}", f(0), f(1));
    std::fs::write(&args[1], s).unwrap();
}

fn sofa_info(args: &[String]) {
    let sofa = sofar::reader::OpenOptions::new().sample_rate(48000.0).normalized(false).open(&args[0]).expect("sofa");
    let h = sofa.hrtf();
    let d = h.dimensions();
    println!("M={} R={} N={} rate={}", d.m, d.r, d.n, sofa.sample_rate());
    let mut keys: Vec<_> = h.attributes.iter().collect();
    keys.sort();
    for (k, v) in keys {
        let v: String = v.chars().take(160).collect();
        println!("{k}: {v}");
    }
    let rp = &h.receiver_position.values;
    println!("ReceiverPosition: {:?}", &rp[..rp.len().min(6)]);
    let sp = &h.source_position.values;
    let (mut zmin, mut zmax) = (f32::MAX, f32::MIN);
    for i in 0..d.m as usize {
        let (x, y, z) = (sp[3 * i], sp[3 * i + 1], sp[3 * i + 2]);
        let el = (z / (x * x + y * y + z * z).sqrt()).asin().to_degrees();
        zmin = zmin.min(el);
        zmax = zmax.max(el);
    }
    println!("elevation range: {zmin:.1} .. {zmax:.1}; delays: {:?}", &h.data_delay.values[..h.data_delay.values.len().min(4)]);
}

fn convert_sofa(args: &[String]) {
    let bytes = std::fs::read(&args[0]).expect("read sofa");
    let out = Path::new(&args[1]);
    let id = out.file_stem().unwrap().to_string_lossy().to_string();
    let info = ProfileInfo {
        name: opt(args, "--name").unwrap_or_else(|| id.clone()),
        source: opt(args, "--source").unwrap_or_default(),
        license: opt(args, "--license").unwrap_or_default(),
        traits: None,
        zenith: false,
    };
    let t = Instant::now();
    let profile = HrtfProfile::from_sofa(&bytes, &id, info).expect("convert");
    profile.save(out).expect("save");
    println!("converted in {} ms -> {}", t.elapsed().as_millis(), out.display());
}

/// The live renderer (real-time path of the live recording) for a fixed
/// position, written like a render (no loudness stage).
fn live(args: &[String]) {
    use engine::live::{LiveControl, LiveRenderer, LiveRoom};
    use std::sync::atomic::Ordering;
    let input = decode_file(Path::new(&args[0])).expect("decode");
    let input = engine::mix::downmix_to_mono(&input);
    let angle = opt(args, "--angle").unwrap_or_else(|| "0".into());
    let centre = is_centre(&angle);
    let angle: f64 = if centre { 0.0 } else { angle.parse().unwrap() };
    let distance: f64 = opt(args, "--distance").map_or(1.0, |v| v.parse().unwrap());
    let height: f64 = opt(args, "--height").map_or(0.0, |v| v.parse().unwrap());
    let hrtf = choice(args);
    let control = LiveControl::new(angle, distance, height);
    control.set_centre(centre);
    if let Some(key) = opt(args, "--preset") {
        let mut params = MixParams::new(hrtf.clone());
        params.reverb = Some(*presets::find(&key).expect("unknown preset"));
        let t = Instant::now();
        *control.room.lock().unwrap() = LiveRoom::new(&params, distance, height);
        eprintln!("room: {} ms", t.elapsed().as_millis());
        control.room_on.store(true, Ordering::Relaxed);
    }
    let el = height.atan2(distance).to_degrees();
    let mono = std::sync::Arc::new(input.channels[0].clone());
    let mut r = LiveRenderer::new(mono, input.sample_rate, &hrtf, (el, el), control.clone());
    control.playing.store(true, Ordering::Relaxed);
    let mut data = Vec::new();
    let mut buf = vec![0.0f32; 2 * 480];
    let t = Instant::now();
    while !control.finished.load(Ordering::Relaxed) {
        r.fill(&mut buf);
        data.extend_from_slice(&buf);
    }
    let secs = data.len() as f64 / 2.0 / input.sample_rate as f64;
    eprintln!("live: {:.2} s audio in {} ms", secs, t.elapsed().as_millis());
    let mut out = engine::AudioBuffer::new(2, data.len() / 2, input.sample_rate);
    for (i, f) in data.chunks(2).enumerate() {
        out.channels[0][i] = f[0];
        out.channels[1][i] = f[1];
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&(out.len() as u32).to_le_bytes());
    for ch in &out.channels {
        for v in ch {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
    std::fs::write(&args[1], bytes).expect("write");
}