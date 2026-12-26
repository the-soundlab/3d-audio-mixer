"""Writes THIRD-PARTY-LICENSES.txt (project folder): the licence texts of
every Rust library compiled into 3D-Audio-Mixer.exe and the setup, read from
the crates' own sources (cargo metadata, offline), plus the C libraries
built with them (wxWidgets, LAME, Vorbis). Run it from rust/ after changing
dependencies:  python third_party_licenses.py
Crates under "MIT OR Apache-2.0" (or similar) are listed with their MIT
text; identical texts are written once with every crate that uses them."""
import hashlib, json, pathlib, re, subprocess, sys

RUST = pathlib.Path(__file__).resolve().parent
OUT = RUST.parent / "THIRD-PARTY-LICENSES.txt"
ROOTS = ["mixer3d", "mixer3d-installer"]
NAMES = re.compile(r"^(licen[cs]e|copying|notice|unlicense|copyright)", re.I)


def metadata():
    out = subprocess.run(["cargo", "metadata", "--format-version", "1", "--offline", "--filter-platform", "x86_64-pc-windows-msvc"],
                         cwd=RUST, capture_output=True, check=True)
    return json.loads(out.stdout)


def shipped(meta):
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    pkgs = {p["id"]: p for p in meta["packages"]}
    members = set(meta["workspace_members"])
    seen, stack = set(), [p["id"] for p in meta["packages"] if p["name"] in ROOTS and p["id"] in members]
    while stack:
        i = stack.pop()
        if i in seen:
            continue
        seen.add(i)
        for d in nodes[i]["deps"]:
            if any(k["kind"] is None for k in d["dep_kinds"]):
                stack.append(d["pkg"])
    return sorted((pkgs[i] for i in seen if i not in members), key=lambda p: (p["name"], p["version"]))


def files_of(pkg):
    root = pathlib.Path(pkg["manifest_path"]).parent
    found = [f for f in sorted(root.iterdir()) if f.is_file() and NAMES.match(f.name)]
    if pkg.get("license_file"):
        f = root / pkg["license_file"]
        if f.is_file() and f not in found:
            found.append(f)
    if not found:
        # C sources vendored in a sub-folder (ogg_vendor/COPYING, ...)
        for sub in sorted(d for d in root.iterdir() if d.is_dir()):
            found.extend(f for f in sorted(sub.iterdir()) if f.is_file() and NAMES.match(f.name))
    return found


def read(f):
    t = f.read_bytes().decode("utf-8", errors="replace").replace("\r\n", "\n").strip("\ufeff\n ")
    return t


def choose(pkg, files):
    """The texts to list for a crate: MIT alone where the crate offers it."""
    lic = pkg.get("license") or ""
    texts = [(f, read(f)) for f in files]
    notices = [(f, t) for f, t in texts if f.name.lower().startswith("notice")]
    if re.search(r"\bMIT\b", lic) and (" OR " in lic or "/" in lic):
        mit = [(f, t) for f, t in texts if "Permission is hereby granted" in t]
        if mit:
            return mit[:1] + notices
    return texts


def norm(t):
    return re.sub(r"\s+", " ", t).strip().lower()


def main():
    meta = metadata()
    pkgs = shipped(meta)
    groups = {}
    missing = []
    for p in pkgs:
        files = files_of(p)
        chosen = choose(p, files)
        label = f'{p["name"]} {p["version"]} ({p.get("license") or "?"})'
        if not chosen:
            missing.append(label)
            continue
        text = "\n\n".join(t for _, t in chosen)
        key = hashlib.sha256(norm(text).encode()).hexdigest()
        groups.setdefault(key, [text, []])[1].append(label)
    lines = [
        "Third-party licences – 3D Audio Mixer",
        "=====================================",
        "",
        "3D-Audio-Mixer.exe and the setup contain the following libraries.",
        "Their licence texts follow, each with the libraries it applies to.",
        "Libraries offered under a choice of licences (e.g. \"MIT OR",
        "Apache-2.0\") are used under the MIT licence. Data that comes with the",
        "program (HRTF profiles, reverb recordings, webcam models, headphone",
        "corrections) is listed in NOTICE.",
        "",
        "The source code of every library is available from crates.io",
        "(https://crates.io/crates/<name>). The MPL-2.0 libraries (Symphonia)",
        "and LAME (LGPL) are used unmodified; LAME's source is part of the",
        "mp3lame-sys crate, and the program can be rebuilt with a modified",
        "LAME from the program's own source code.",
        "",
    ]
    for text, users in sorted(groups.values(), key=lambda g: g[1][0].lower()):
        lines.append("-" * 76)
        lines.append("Used by: " + ", ".join(users))
        lines.append("-" * 76)
        lines.append(text)
        lines.append("")
    extra = extra_c_libraries(pkgs)
    lines.extend(extra)
    if missing:
        lines.append("-" * 76)
        lines.append("Libraries whose package contains no licence file (licence as declared")
        lines.append("in the package; those offered under Apache-2.0 are used under it, its")
        lines.append("text is the file LICENSE of this program):")
        lines.append("-" * 76)
        lines.extend(missing)
        lines.append("")
    for title, path in [
        ("GNU General Public License 3.0 (the LGPL-3.0 above refers to it)", RUST / "licenses" / "GPL-3.0.txt"),
        ("AutoEq (built-in headphone corrections, Jaakko Pasanen)", RUST / "data" / "headphones" / "LICENSE-AutoEq.txt"),
    ]:
        lines.extend(["-" * 76, title, "-" * 76, read(path), ""])
    OUT.write_bytes("\n".join(lines).replace("\n", "\r\n").encode("utf-8"))
    print(f"{OUT}: {len(pkgs)} crates, {len(groups)} texts, missing {len(missing)}: {missing}")


def extra_c_libraries(pkgs):
    out = []
    by_name = {p["name"]: pathlib.Path(p["manifest_path"]).parent for p in pkgs}
    want = [
        ("wxWidgets (built by wxdragon-sys)", "wxdragon-sys", ["docs/licence.txt", "docs/licendoc.txt", "docs/lgpl.txt"]),
        ("LAME (built by mp3lame-sys)", "mp3lame-sys", ["lame/COPYING", "lame/LICENSE", "COPYING"]),
    ]
    for title, crate, rels in want:
        root = by_name.get(crate)
        if not root:
            continue
        found = []
        for rel in rels:
            hits = list(root.glob(rel)) + list(root.glob("**/" + rel))
            for h in hits:
                if h.is_file() and h not in found:
                    found.append(h)
                    break
        if not found:
            # wxWidgets sources may be fetched into the build folder
            for h in (RUST / "target" / "release").glob("**/wxWidgets*/docs/licence.txt"):
                found.append(h)
                break
        if not found:
            print(f"warning: no licence text found for {title}", file=sys.stderr)
            continue
        out.append("-" * 76)
        out.append(title)
        out.append("-" * 76)
        for f in found:
            out.append(read(f))
            out.append("")
    return out


main()
