//! Random input against the whole app: whatever happens, it must not panic, and the editor's
//! cursor must stay inside its text.
//! Also: how the work scales with a large vault (an ignored test, run on demand).

use super::*;
use crate::kitty::{Event, Mouse};
use crate::pyrandom::PyRandom;

const KEYS: &[&str] = &[
    "a",
    "b",
    "é",
    "日",
    "🙂",
    " ",
    "[",
    "]",
    "#",
    "-",
    "*",
    "`",
    "|",
    ">",
    "=",
    "_",
    "(",
    ")",
    "enter",
    "backspace",
    "delete",
    "tab",
    "shift+tab",
    "left",
    "right",
    "up",
    "down",
    "home",
    "end",
    "pageup",
    "pagedown",
    "ctrl+home",
    "ctrl+end",
    "shift+left",
    "shift+right",
    "shift+up",
    "shift+down",
    "ctrl+left",
    "ctrl+right",
    "alt+backspace",
    "ctrl+z",
    "ctrl+shift+z",
    "ctrl+a",
    "ctrl+c",
    "ctrl+x",
    "ctrl+v",
    "ctrl+p",
    "ctrl+n",
    "esc",
    "f1",
    "f2",
    "f3",
    "ctrl+g",
    "ctrl+e",
    "ctrl+s",
    "ctrl+enter",
    "ctrl+alt+left",
    "ctrl+alt+right",
    "f5",
    "y",
    "n",
    "A",
    "r",
    "d",
    "c",
    "p",
    "u",
    "v",
    "V",
    ":",
    "/",
    "?",
    "g",
    "G",
    "x",
    "J",
    "~",
    "w",
    "e",
    "o",
    "O",
    "i",
    "I",
    "$",
    "0",
    "1",
    "2",
    "3",
    "f",
    "t",
    "%",
    "ctrl+w",
    "ctrl+o",
    "ctrl+i",
    "ctrl+r",
    "ctrl+d",
    "ctrl+u",
    "ctrl+e",
    "ctrl+y",
    "super+g",
    "super+e",
    "super+p",
    "super+s",
    "super+[",
    "super+]",
    "shift+super+n",
    "z",
    "h",
    "j",
    "k",
    "l",
    "ctrl+f",
    "shift+enter",
    "N",
    "ctrl+t",
];

fn run(seed: u32, vim: bool, events: usize) {
    let d = tempfile::tempdir().unwrap();
    let files = [
        (
            "Home",
            "# Home\n\nSee [[Other]] and [[Notes/Idea|an idea]].\n- item\n  - [ ] task **b** `c`\n> quote\n---\n```\ncode\n```\n",
        ),
        ("Other", "back to [[Home]]\n日本語 [[ghost]]"),
        ("Notes/Idea", "# Idea\n\n1. one\n2. two"),
    ];
    for (name, text) in files {
        let p = d.path().join(format!("{name}.md"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let out = d.path().join("out");
    // each seed starts in another view; F3 switches between them along the way
    let view = crate::config::ViewMode::ALL[seed as usize % 3];
    let cfg = Config { vim, view, ..Config::default() };
    let mut app = App::new(Vault::new(d.path()), Some("Home"), Some(&out), cfg);
    app.layout(120, 40);
    app.graph.resize(300, 200, 1.0);
    let mut rng = PyRandom::new(seed);
    for step in 0..events {
        match rng.randbelow(100) {
            0..70 => {
                let k = KEYS[rng.randbelow(KEYS.len())];
                if !app.on_event(&Event::Key(k.into())) {
                    // quit asked for: carry on as a fresh app on the same vault
                    app = App::new(Vault::new(d.path()), None, Some(&out), Config { vim, view, ..Config::default() });
                    app.layout(120, 40);
                }
                if k == "esc" && rng.random() < 0.5 {
                    app.on_event(&Event::Release("esc".into()));
                }
            }
            70..80 => {
                let (col, row) = (rng.randbelow(130) as i32 - 5, rng.randbelow(45) as i32 - 2);
                let m = Mouse {
                    x: col,
                    y: row,
                    button: [0, 0, 0, 2, 3, 8, 9][rng.randbelow(7)],
                    press: rng.random() < 0.6,
                    motion: rng.random() < 0.4,
                    wheel: [0, 0, 0, 1, -1][rng.randbelow(5)],
                    ctrl: rng.random() < 0.1,
                    shift: rng.random() < 0.1,
                    leave: rng.random() < 0.03,
                    ..Mouse::default()
                };
                app.on_mouse(m, col, row, col * 3, row * 5);
            }
            80..85 => {
                let text = ["x\ny", "[[Pasted]]", "", "日本\n\n", "  - [ ] task\n"][rng.randbelow(5)];
                app.on_event(&Event::Paste(text.into()));
            }
            85..87 => app.layout(rng.randint(1, 200) as i32, rng.randint(1, 60) as i32),
            // about as wide as the graph and files beside the editor need, or narrower
            87 => app.layout(rng.randint(14, 64) as i32, rng.randint(6, 30) as i32),
            88..91 => {
                // Someone else edits, creates or deletes notes on disk.
                let name = ["Home", "Other", "Notes/Idea", "Fresh"][rng.randbelow(4)];
                let path = d.path().join(format!("{name}.md"));
                if rng.random() < 0.3 {
                    let _ = std::fs::remove_file(&path);
                } else {
                    let _ = std::fs::write(&path, ["", "short", "[[Home]]\n\n\nend", "日本\n[["][rng.randbelow(4)]);
                }
                let _ = path.parent().map(std::fs::create_dir_all);
                app.rescan();
            }
            _ => {
                app.tick();
                (app.sync_due, app.save_due) = (Some(0.0), Some(0.0));
                app.tick();
                app.graph.update(1.0 / 60.0);
            }
        }
        let (surfaces, cur) = app.draw_text();
        check_surfaces(&app, &surfaces, cur, &format!("seed {seed} step {step}"));
        if step % 50 == 0 {
            app.graph.render();
            app.sheet_image(200, 120, 1.0);
        }
        let doc = &app.pane.doc;
        let (r, c) = doc.cur;
        assert!(
            r < doc.lines.len() && doc.lines[r].is_char_boundary(c),
            "seed {seed} step {step}: cursor {:?}",
            doc.cur
        );
    }
}

/// What is drawn is inside the window, and no two surfaces overlap (where they did, the rows of
/// one would be drawn over the other's whenever one of them changed). Not checked in windows too
/// small to lay out.
fn check_surfaces(app: &App, surfaces: &[crate::screen::Surface], cur: Option<(i32, i32)>, at: &str) {
    if app.cols < 10 || app.rows < 6 {
        return;
    }
    let rects: Vec<_> = surfaces.iter().filter(|s| s.w > 0 && s.h > 0).map(|s| (s.x0, s.y0, s.w, s.h)).collect();
    for &(x, y, w, h) in &rects {
        assert!(
            x >= 0 && y >= 0 && x + w <= app.cols && y + h <= app.rows,
            "{at}: {rects:?} in {}x{}",
            app.cols,
            app.rows
        );
    }
    for (i, a) in rects.iter().enumerate() {
        for b in &rects[i + 1..] {
            let apart = a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1;
            assert!(apart, "{at}: {a:?} overlaps {b:?} in {}x{}", app.cols, app.rows);
        }
    }
    if let Some((x, y)) = cur {
        assert!(
            (0..app.cols).contains(&x) && (0..app.rows).contains(&y),
            "{at}: cursor {x},{y} in {}x{}",
            app.cols,
            app.rows
        );
    }
}

/// How many seeds to try: 3 by default, more with LETHYN_STRESS_SEEDS for a deep run.
fn seeds() -> u32 {
    std::env::var("LETHYN_STRESS_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(3)
}

#[test]
fn random_input_never_breaks_the_app() {
    for seed in 1..=seeds() {
        run(seed, false, 4000);
    }
}

#[test]
fn random_input_never_breaks_the_app_in_vim_mode() {
    for seed in 1..=seeds() {
        run(seed + 1000, true, 4000);
    }
}

/// How the non-drawing work scales with a large vault (10k notes). Run on demand:
/// `cargo test --release print_scale_costs -- --ignored --nocapture`
#[test]
#[ignore]
fn print_scale_costs() {
    let d = tempfile::tempdir().unwrap();
    crate::vault::write_demo_vault(d.path(), 7, 10_000).unwrap();
    let t = std::time::Instant::now();
    let mut v = crate::vault::Vault::new(d.path());
    eprintln!("first scan {:?} ({} notes)", t.elapsed(), v.notes.len());
    let t = std::time::Instant::now();
    v.scan();
    eprintln!("rescan (nothing changed) {:?}", t.elapsed());
    let t = std::time::Instant::now();
    let (n, e) = v.graph();
    eprintln!("vault.graph {:?} ({} nodes, {} edges)", t.elapsed(), n.len(), e.len());
    let t = std::time::Instant::now();
    let mut tree = crate::files::FileTree::default();
    tree.refresh(&v);
    eprintln!("file tree refresh {:?}", t.elapsed());
    let t = std::time::Instant::now();
    let mut app = crate::app::App::new(v, None, None, crate::config::Config::default());
    eprintln!("App::new {:?}", t.elapsed());
    app.layout(200, 60);
    let t = std::time::Instant::now();
    for _ in 0..10 {
        app.draw_text();
    }
    eprintln!("draw_text {:?} per frame", t.elapsed() / 10);
    let t = std::time::Instant::now();
    app.pane.doc.insert("[[New link]] ");
    app.sync_links();
    eprintln!("typing a new link: sync {:?}", t.elapsed());
    let t = std::time::Instant::now();
    app.tick();
    eprintln!("tick {:?}", t.elapsed());
}

#[test]
#[ignore]
fn print_long_line_costs() {
    let words = "lorem ipsum dolor sit amet, a [[Link]] with **bold** and `code` and *it* plus 日本語 text. ";
    let line: String = words.repeat(1_000_000 / words.len() + 1);
    let cases = [
        ("1MB line", format!("# Long\n\n{line}\n"), vec!["down", "down"]),
        ("1MB line end", format!("# Long\n\n{line}\n"), vec!["down", "down", "end"]),
        ("100k lines", format!("# Long\n\n{}", vec![words; 100_000].join("\n")), vec!["ctrl+end"]),
        ("50x100k", format!("# Long\n\n{}", vec![&line[..100_000]; 50].join("\n")), vec!["ctrl+end", "up"]),
    ];
    for view in crate::config::ViewMode::ALL {
        for (name, text, keys) in &cases {
            let d = tempfile::tempdir().unwrap();
            std::fs::write(d.path().join("Long.md"), text).unwrap();
            std::fs::write(d.path().join("Link.md"), "# Link\n").unwrap();
            let cfg = Config { vim: false, view, ..Config::default() };
            let mut app = App::new(Vault::new(d.path()), Some("Long"), None, cfg);
            app.layout(120, 40);
            for k in keys {
                app.on_event(&Event::Key((*k).into()));
            }
            app.draw_text();
            let (mut ev, mut tick, mut draw) = (0.0, 0.0, 0.0);
            let n = 10;
            for _ in 0..n {
                let t = std::time::Instant::now();
                app.on_event(&Event::Key("Q".into()));
                ev += t.elapsed().as_secs_f64();
                let t = std::time::Instant::now();
                app.tick();
                tick += t.elapsed().as_secs_f64();
                let t = std::time::Instant::now();
                app.draw_text();
                draw += t.elapsed().as_secs_f64();
            }
            let t = std::time::Instant::now();
            app.sync_links();
            let sync = t.elapsed().as_secs_f64();
            let t = std::time::Instant::now();
            app.save();
            let save = t.elapsed().as_secs_f64();
            let ms = |x: f64| x * 1000.0 / n as f64;
            eprintln!(
                "{view:?} {name:14} key {:7.2} tick {:7.2} draw {:7.2} ms | sync {:7.1} save {:7.1} ms",
                ms(ev),
                ms(tick),
                ms(draw),
                sync * 1000.0,
                save * 1000.0
            );
        }
    }
}
