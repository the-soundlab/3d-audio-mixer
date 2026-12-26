//! Builds 3d-audio-mixer-installer.exe: appends the program files to the
//! setup stub (format: see payload.rs).
//!
//! mixer3d-pack --stub <setup stub exe> --root <project folder> --exe <3D-Audio-Mixer.exe> --out <setup exe>

#[allow(dead_code)] // (the setup uses the rest)
mod payload;

use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};
use payload::{Entry, Footer, Index};
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Files of the program next to 3D-Audio-Mixer.exe (relative to the project
/// folder); the profiles folder is added completely.
const EXTRA_FILES: [&str; 5] =
    ["LICENSE", "NOTICE", "THIRD-PARTY-LICENSES.txt", "reverb-ir-LICENSE.txt", "webcam-models-LICENSE.txt"];

fn arg(args: &[String], name: &str) -> Option<PathBuf> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(PathBuf::from)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(stub), Some(root), Some(exe), Some(out)) =
        (arg(&args, "--stub"), arg(&args, "--root"), arg(&args, "--exe"), arg(&args, "--out"))
    else {
        eprintln!("usage: mixer3d-pack --stub <setup stub> --root <project folder> --exe <3D-Audio-Mixer.exe> --out <setup exe>");
        std::process::exit(2);
    };
    if let Err(e) = pack(&stub, &root, &exe, &out) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn pack(stub: &Path, root: &Path, exe: &Path, out: &Path) -> io::Result<()> {
    let mut files: Vec<(String, PathBuf)> = vec![("3D-Audio-Mixer.exe".into(), exe.to_path_buf())];
    for name in EXTRA_FILES {
        files.push((name.into(), root.join(name)));
    }
    let mut profiles: Vec<PathBuf> = std::fs::read_dir(root.join("profiles"))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file())
        .collect();
    profiles.sort();
    for p in profiles {
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        files.push((format!("profiles/{name}"), p));
    }

    // the stub without an older payload (packing a packed file again) and
    // without a signature (the finished setup is signed as a whole)
    let mut stub_file = File::open(stub)?;
    let stub_len = match Footer::read(&mut stub_file)? {
        Some(f) => f.data_offset,
        None => payload::unsigned_len(&mut stub_file)?,
    };
    stub_file.seek(SeekFrom::Start(0))?;
    let mut stub_bytes = Vec::new();
    (&mut stub_file).take(stub_len).read_to_end(&mut stub_bytes)?;
    payload::clear_signature_entry(&mut stub_bytes);

    let tmp = out.with_extension("exe.part");
    let mut writer = BufWriter::with_capacity(1 << 20, File::create(&tmp)?);
    writer.write_all(&stub_bytes)?;

    let mut crc = Crc::new();
    let mut entries = Vec::new();
    let mut encoder = DeflateEncoder::new(CountingWriter { inner: writer, count: 0 }, Compression::best());
    let mut buf = vec![0u8; 1 << 20];
    for (name, path) in &files {
        let mut f = File::open(path).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        let mut size = 0u64;
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            crc.update(&buf[..n]);
            encoder.write_all(&buf[..n])?;
            size += n as u64;
        }
        println!("{name}: {size} bytes");
        entries.push(Entry { path: name.clone(), size });
    }
    let counting = encoder.finish()?;
    let data_len = counting.count;
    let mut writer = counting.inner;
    let index = Index { version: env!("CARGO_PKG_VERSION").into(), files: entries };
    let mut json = serde_json::to_vec(&index)?;
    // end on a multiple of 8 (an Authenticode signature then follows directly)
    while (stub_len + data_len + json.len() as u64 + payload::FOOTER_LEN) % 8 != 0 {
        json.push(b' ');
    }
    writer.write_all(&json)?;
    let footer = Footer { data_offset: stub_len, data_len, index_len: json.len() as u64, crc: crc.sum() };
    writer.write_all(&footer.to_bytes())?;
    writer.flush()?;
    drop(writer);
    std::fs::rename(&tmp, out)?;
    let total: u64 = index.files.iter().map(|e| e.size).sum();
    println!(
        "{}: {} files, {:.1} MB -> {:.1} MB (setup program {:.1} MB)",
        out.display(),
        index.files.len(),
        total as f64 / 1e6,
        (stub_len + data_len) as f64 / 1e6,
        stub_len as f64 / 1e6
    );
    // read it back once
    let payload = payload::open(out)?.ok_or_else(payload::damaged)?;
    payload.extract(|_, _| Ok(()))?;
    println!("check: OK");
    Ok(())
}

struct CountingWriter<W: Write> {
    inner: W,
    count: u64,
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(data)?;
        self.count += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
