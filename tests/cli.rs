//! The command line: snapshots, the demo vault, settings, and error messages.

use std::path::Path;
use std::process::{Command, Output};

fn lethyn(args: &[&str], config: &Path, cache: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lethyn"))
        .args(args)
        .env("XDG_CONFIG_HOME", config)
        .env("XDG_CACHE_HOME", cache)
        .env_remove("LETHYN_CONFIG")
        .output()
        .unwrap()
}

fn text(o: &Output) -> (String, String) {
    (String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

/// (width, height, channels, first pixel) of a PNG.
fn png_info(path: &Path) -> (u32, u32, usize, Vec<u8>) {
    let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
    let mut r = dec.read_info().unwrap();
    let mut buf = vec![0; r.output_buffer_size().unwrap()];
    let info = r.next_frame(&mut buf).unwrap();
    let channels = info.color_type.samples();
    (info.width, info.height, channels, buf[..channels].to_vec())
}

fn gif_frames(path: &Path) -> usize {
    let mut d = gif::DecodeOptions::new().read_info(std::fs::File::open(path).unwrap()).unwrap();
    let mut n = 0;
    while d.read_next_frame().unwrap().is_some() {
        n += 1;
    }
    n
}

struct Dirs {
    tmp: tempfile::TempDir,
}

impl Dirs {
    fn new() -> Dirs {
        let d = Dirs { tmp: tempfile::tempdir().unwrap() };
        std::fs::create_dir_all(d.config()).unwrap();
        d
    }
    fn path(&self, p: &str) -> std::path::PathBuf {
        self.tmp.path().join(p)
    }
    fn config(&self) -> std::path::PathBuf {
        self.path("config")
    }
    fn run(&self, args: &[&str]) -> Output {
        lethyn(args, &self.config(), &self.path("cache"))
    }
    fn vault(&self, files: &[(&str, &str)]) -> String {
        let v = self.path("v");
        std::fs::create_dir_all(&v).unwrap();
        for (name, body) in files {
            std::fs::write(v.join(format!("{name}.md")), body).unwrap();
        }
        v.to_string_lossy().into_owned()
    }
    fn settings(&self, body: &str) {
        let p = self.config().join("lethyn/lethyn.yml");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }
}

#[test]
fn snapshot_png_and_gif_from_a_vault() {
    let d = Dirs::new();
    let v = d.vault(&[("a", "[[b]] [[c]]")]);
    let png = d.path("g.png");
    let o = d.run(&[&v, "--snapshot", png.to_str().unwrap(), "--size", "320x200", "--ticks", "20", "--open", "a"]);
    assert!(o.status.success(), "{:?}", text(&o));
    let (w, h, _, _) = png_info(&png);
    assert_eq!((w, h), (320, 200));
    let gif = d.path("g.gif");
    let o = d.run(&[&v, "--snapshot", gif.to_str().unwrap(), "--size", "160x100", "--seconds", "0.5"]);
    assert!(o.status.success() && text(&o).0.contains("frames"), "{:?}", text(&o));
    assert_eq!(gif_frames(&gif), 15);
}

fn count_notes(dir: std::path::PathBuf) -> usize {
    let (mut stack, mut notes) = (vec![dir], 0);
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else if e.path().extension().is_some_and(|x| x == "md") {
                notes += 1;
            }
        }
    }
    notes
}

#[test]
fn demo_vault_is_generated_on_first_run() {
    let d = Dirs::new();
    let png = d.path("g.png");
    let o = d.run(&["--snapshot", png.to_str().unwrap(), "--size", "100x80", "--ticks", "5"]);
    assert!(o.status.success(), "{:?}", text(&o));
    assert_eq!(count_notes(d.path("cache/lethyn/demo-vault")), 142);
}

#[test]
fn extra_demo_notes_leave_the_plain_demo_vault_alone() {
    let d = Dirs::new();
    let png = d.path("g.png");
    let snap = ["--snapshot", png.to_str().unwrap(), "--size", "100x80", "--ticks", "5"];
    let nodes = |o: &std::process::Output| text(o).0.split(" nodes").next().unwrap().trim().to_string();
    let o = d.run(&[&["--demo-extra", "20"], &snap[..]].concat());
    assert!(o.status.success(), "{:?}", text(&o));
    assert_eq!(nodes(&o), "163");
    let o = d.run(&snap);
    assert!(o.status.success(), "{:?}", text(&o));
    assert_eq!(nodes(&o), "143");
    assert_eq!(count_notes(d.path("cache/lethyn/demo-vault")), 142);
    assert_eq!(count_notes(d.path("cache/lethyn/demo-vault-20")), 162);
}

#[test]
fn bad_vault_version_and_needing_a_terminal() {
    let d = Dirs::new();
    let o = d.run(&[d.path("missing").to_str().unwrap()]);
    assert!(!o.status.success() && text(&o).1.contains("Not a folder"));
    let o = d.run(&["--version"]);
    assert!(o.status.success() && text(&o).0.starts_with("lethyn "));
    let v = d.vault(&[]);
    let o = d.run(&[&v]);
    assert!(!o.status.success() && text(&o).1.contains("interactive terminal"), "{:?}", text(&o));
}

#[test]
fn init_config_writes_once() {
    let d = Dirs::new();
    let o = d.run(&["--init-config"]);
    assert!(text(&o).0.contains("every setting is listed there"));
    let written = std::fs::read_to_string(d.config().join("lethyn/lethyn.yml")).unwrap();
    assert!(written.starts_with("# lethyn settings.") && written.contains("#   accent: \"#8a5cf5\""));
    let o = d.run(&["--init-config"]);
    assert!(!o.status.success() && text(&o).1.contains("already exists"));
}

#[test]
fn bad_settings_stop_before_the_terminal_is_touched() {
    let d = Dirs::new();
    d.settings("colours: {}\n");
    let v = d.vault(&[]);
    let o = d.run(&[&v]);
    let err = text(&o).1;
    assert!(!o.status.success());
    assert!(
        err.starts_with("lethyn: ")
            && err.contains("lethyn.yml: invalid settings:\n  colours: unknown setting (did you mean colors?)"),
        "{err}"
    );
    assert!(o.stdout.is_empty());
}

#[test]
fn settings_reach_the_snapshot_and_the_flag_overrides_them() {
    let d = Dirs::new();
    d.settings("transparent: true\ncolors:\n  background: \"#102030\"\n");
    let v = d.vault(&[("a", "[[b]]")]);
    let out = d.path("g.png");
    let o = d.run(&[&v, "--snapshot", out.to_str().unwrap(), "--size", "120x80", "--ticks", "5"]);
    assert!(o.status.success(), "{:?}", text(&o));
    let (_, _, channels, first) = png_info(&out);
    assert!(channels == 4 && first[3] == 0);
    let o = d.run(&[&v, "--snapshot", out.to_str().unwrap(), "--size", "120x80", "--ticks", "5", "--no-transparent"]);
    assert!(o.status.success());
    assert_eq!(png_info(&out).3[..3], [16, 32, 48]);
}

#[test]
fn bad_snapshot_size_or_format_is_an_error_not_a_crash() {
    let d = Dirs::new();
    let v = d.vault(&[("a", "[[b]]")]);
    let png = d.path("g.png");
    for size in ["abc", "0x0", "320x0", "320x", "x200"] {
        let o = d.run(&[&v, "--snapshot", png.to_str().unwrap(), "--size", size]);
        assert!(!o.status.success(), "{size}");
        assert_eq!(text(&o).1.trim(), format!("--size: expected WxH, got {size:?}"));
    }
    for name in ["g.jpg", "g"] {
        let out = d.path(name);
        let o = d.run(&[&v, "--snapshot", out.to_str().unwrap(), "--size", "120x80", "--ticks", "5"]);
        assert!(!o.status.success(), "{name}");
        assert!(text(&o).1.contains("--snapshot: expected a .png or .gif file"), "{:?}", text(&o));
        assert!(!out.exists(), "{name}");
    }
    let upper = d.path("G.PNG");
    let o = d.run(&[&v, "--snapshot", upper.to_str().unwrap(), "--size", "120x80", "--ticks", "5"]);
    assert!(o.status.success(), "{:?}", text(&o));
    assert_eq!(png_info(&upper).0, 120);
}
