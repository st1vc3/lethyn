//! End-to-end: the real app in a fake Kitty terminal, driven by real key and mouse bytes.

mod harness;

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use harness::{FakeKitty, Options};

const ACCENT: [i32; 3] = [138, 92, 245];
const BACKGROUND: [u8; 3] = [30, 30, 30];

/// A vault with three notes, its own settings folder and export folder.
struct Ctx {
    _dir: tempfile::TempDir,
    vault: PathBuf,
    config: PathBuf,
    out: PathBuf,
}

fn ctx() -> Ctx {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    std::fs::create_dir_all(vault.join("Notes")).unwrap();
    std::fs::write(vault.join("Home.md"), "# Home\n\nSee [[Other]].\n").unwrap();
    std::fs::write(vault.join("Other.md"), "# Other\n\nBack to [[Home]].\n").unwrap();
    std::fs::write(vault.join("Notes/Idea.md"), "# Idea\n").unwrap();
    let (config, out) = (dir.path().join("config"), dir.path().join("out"));
    // Vim mode is the default: a test of the plain editor says so (tests that write their own
    // settings file say it there too).
    std::fs::create_dir_all(config.join("lethyn")).unwrap();
    std::fs::write(config.join("lethyn/lethyn.yml"), "editor: {vim: false}\n").unwrap();
    Ctx { vault, config, out, _dir: dir }
}

impl Ctx {
    fn run(&self) -> FakeKitty {
        self.run_with(Options::default())
    }

    fn run_with(&self, mut o: Options) -> FakeKitty {
        // Tests (and the apps they launch) never read the user's own settings file.
        o.env.push(("XDG_CONFIG_HOME".into(), self.config.to_string_lossy().into()));
        let args: Vec<String> = [
            self.vault.to_str().unwrap(),
            "--open",
            "Home",
            "--fps",
            "120",
            "--export-dir",
            self.out.to_str().unwrap(),
        ]
        .map(String::from)
        .into();
        let args = [args, std::mem::take(&mut o.args)].concat();
        let mut k = FakeKitty::start(Path::new(env!("CARGO_BIN_EXE_lethyn")), &args, o);
        k.wait_for("the editor", 10.0, |k| k.line(0).contains("Home"));
        k
    }

    fn files_in_out(&self, ext: &str) -> Vec<PathBuf> {
        std::fs::read_dir(&self.out)
            .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == ext)).collect())
            .unwrap_or_default()
    }
}

fn header(k: &FakeKitty) -> String {
    k.line(0)
}

fn sleep(s: f64) {
    std::thread::sleep(Duration::from_secs_f64(s));
}

/// Column of the vertical divider (in characters of the row's text).
fn divider_col(k: &FakeKitty) -> usize {
    k.line(2).chars().position(|c| c == '│').expect("divider")
}

/// Cell of a label in the left column (file browser).
fn find_left(k: &FakeKitty, label: &str) -> (f64, f64) {
    let d = divider_col(k);
    for (y, line) in k.lines().iter().enumerate().skip(1) {
        let left: String = line.chars().take(d).collect();
        if let Some(x) = left.find(label) {
            return (left[..x].chars().count() as f64, y as f64);
        }
    }
    panic!("{label:?} not in the file browser\n{}", k.text());
}

fn find_right(k: &FakeKitty, text: &str) -> (f64, f64) {
    let d = divider_col(k);
    for (y, line) in k.lines().iter().enumerate() {
        let start: usize = line.char_indices().nth(d).map_or(line.len(), |(i, _)| i);
        if let Some(x) = line[start..].find(text) {
            return (line[..start + x].chars().count() as f64, y as f64);
        }
    }
    panic!("{text:?} not in the editor\n{}", k.text());
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn startup_layout_and_clean_exit() {
    let c = ctx();
    let mut k = c.run();
    k.wait_for("a frame", 5.0, FakeKitty::has_image);
    assert_eq!(divider_col(&k), 60);
    let img = k.image();
    let key = |n: &str| img.keys[n].clone();
    assert_eq!((key("c"), key("r"), key("s"), key("v")), ("60".into(), "22".into(), "600".into(), "440".into()));
    assert!(img.pixels().all(|(_, _, p)| p[3] == 255)); // opaque frame
    assert!(k.line(22).contains("Files"));
    assert!(k.status().contains("hold Esc for all keys")); // where to find every key
    assert_eq!(k.transports(), ["shm"]);
    assert_eq!(k.quit(), 0);
    let raw = k.raw();
    let tail = String::from_utf8_lossy(&raw[raw.len().saturating_sub(120)..]).into_owned();
    assert!(tail.contains("\x1b[<u") && tail.contains("\x1b[?1049l") && tail.contains("\x1b[?25h")); // terminal restored
}

#[test]
fn typing_a_link_with_autocomplete_saves_and_animates() {
    let c = ctx();
    let mut k = c.run();
    k.settle(0.4);
    let frames = k.frames();
    k.key(&["ctrl+end"]);
    k.type_text("Next: [[Ide");
    k.wait_text("Idea", 3.0); // the popup
    k.key(&["enter"]);
    k.wait_text("Next: [[Idea]]", 5.0);
    let home = c.vault.join("Home.md");
    k.wait_for("autosave", 4.0, |_| read(&home).contains("[[Idea]]"));
    k.wait_for("the link animation", 3.0, |k| k.frames() > frames + 10);
}

#[test]
fn new_note_follow_link_creates_file_and_history() {
    let c = ctx();
    let mut k = c.run();
    k.key(&["ctrl+n"]);
    k.type_text("Fresh");
    k.key(&["enter"]);
    k.wait_for("the new note", 3.0, |k| header(k).contains("Fresh"));
    assert!(c.vault.join("Fresh.md").exists());
    k.type_text("[[Ghosty");
    k.key(&["enter"]); // "+ new note" is pre-selected
    k.wait_text("[[Ghosty]]", 5.0);
    k.key(&["left", "left", "left", "ctrl+enter"]);
    k.wait_for("following the link", 3.0, |k| header(k).contains("Ghosty"));
    assert!(c.vault.join("Ghosty.md").exists());
    k.key(&["ctrl+-"]);
    k.wait_for("going back", 3.0, |k| header(k).contains("Fresh"));
    k.key(&["ctrl+shift+-"]);
    k.wait_for("going forward", 3.0, |k| header(k).contains("Ghosty"));
}

#[test]
fn a_followed_link_is_still_there_after_going_back() {
    let c = ctx();
    let mut k = c.run();
    k.key(&["ctrl+end"]);
    k.type_text("Also [[Ghosty");
    k.key(&["enter"]);
    k.wait_text("Also [[Ghosty]]", 5.0);
    let home = c.vault.join("Home.md");
    k.wait_for("autosave", 4.0, |_| read(&home).contains("[[Ghosty]]"));
    k.key(&["left", "left", "left", "ctrl+enter"]); // the cursor is inside the link
    k.wait_for("following the link", 3.0, |k| header(k).contains("Ghosty"));
    k.key(&["ctrl+alt+left"]);
    k.wait_for("going back", 3.0, |k| header(k).contains("Home"));
    assert!(k.text().contains("Also [[Ghosty]]"), "{}", k.text());
    k.key(&["ctrl+end"]);
    k.type_text(" more");
    k.wait_for("autosave", 4.0, |_| read(&home).contains("more"));
    assert!(read(&home).contains("Also [[Ghosty]] more"), "{}", read(&home));
}

#[test]
fn live_preview_renders_markdown_off_the_cursor_line() {
    let c = ctx();
    let home = c.vault.join("Home.md");
    std::fs::write(&home, "# Home\n\nSee [[Other|the other]] and **bold**.\n  - [ ] task\n> quote\n\nlast").unwrap();
    let settings = c.config.join("lethyn/lethyn.yml");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, "editor: {view: live, vim: false}\n").unwrap();
    let mut k = c.run();
    // The note opens below its title: that line shows its source, the others are rendered.
    k.wait_text("See [[Other|the other]] and **bold**.", 5.0);
    let text = k.text();
    assert!(text.contains("   ☐ task") && text.contains("│ quote") && !text.contains("# Home"), "{text}");
    let (x, y) = find_right(&k, "Home");
    assert_eq!(k.line(y as usize).chars().nth(x as usize - 1), Some(' ')); // the heading without its #
    k.key(&["down"]);
    k.wait_text("See the other and bold.", 3.0);
    k.wait_text("  - [ ] task", 3.0);
    assert!(k.underlined(find_right(&k, "the other").0 as u16, 4));

    // Clicking a box ticks the task and leaves the cursor where it was.
    k.key(&["ctrl+end"]);
    k.wait_text("☐ task", 3.0);
    let (x, y) = find_right(&k, "☐");
    k.mouse(x, y, "click");
    k.wait_text("☑ task", 3.0);
    k.type_text("!"); // the cursor is still at the end
    k.wait_for("autosave", 4.0, |_| read(&home).ends_with("  - [x] task\n> quote\n\nlast!"));

    // ctrl+click on a rendered link follows it.
    let (x, y) = find_right(&k, "the other");
    k.mouse_with(x + 2.0, y, "click", true, false, None);
    k.wait_for("following the link", 3.0, |k| header(k).contains("Other"));
    k.key(&["ctrl+-"]);
    k.wait_for("going back", 3.0, |k| header(k).contains("Home"));

    // The picker's 1 shows the raw Markdown everywhere, 2 live preview again.
    k.key(&["f3", "1"]);
    k.wait_text("# Home", 3.0);
    k.wait_text("View: raw Markdown", 3.0);
    k.key(&["f3", "2"]);
    k.wait_for("the title rendered", 3.0, |k| !k.text().contains("# Home"));
}

#[test]
fn the_raw_view_is_the_default_and_f3_picks_another() {
    let c = ctx();
    let mut k = c.run();
    k.wait_text("# Home", 5.0);
    k.key(&["f3"]);
    k.wait_text("3 Side by side", 3.0);
    k.key(&["esc"]);
    k.wait_for("the picker to close", 3.0, |k| !k.text().contains("Side by side"));
    k.key(&["f3", "enter"]); // the picker starts on the next view
    k.wait_text("View: live preview", 3.0);
    k.wait_for("the title rendered", 3.0, |k| !k.text().contains("# Home"));
}

/// Cell of `text` anywhere on screen.
fn find(k: &FakeKitty, text: &str) -> (f64, f64) {
    for (y, line) in k.lines().iter().enumerate() {
        if let Some(x) = line.find(text) {
            return (line[..x].chars().count() as f64, y as f64);
        }
    }
    panic!("{text:?} not on screen\n{}", k.text());
}

#[test]
fn side_by_side_shows_raw_and_rendered() {
    let c = ctx();
    let home = c.vault.join("Home.md");
    std::fs::write(&home, "# Home\n\nSee [[Other|the other]] and **bold**.\n- [ ] task\n").unwrap();
    let settings = c.config.join("lethyn/lethyn.yml");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, "editor: {view: split, vim: false}\n").unwrap();
    let mut k = c.run();

    // 120 columns: raw on the left, rendered on the right, and no room for the graph.
    k.wait_text("See the other and bold.", 5.0);
    let (raw, _) = find(&k, "See [[Other|the other]] and **bold**.");
    let (rendered, y) = find(&k, "See the other and bold.");
    assert!(raw < 59.0 && rendered > 60.0, "{}", k.text());
    assert_eq!(k.line(y as usize).chars().nth(rendered as usize - 2), Some('▎')); // the cursor's line
    assert!(!k.has_image());

    // The rendered side: a box ticks the task, ctrl+click follows a link.
    let (x, y) = find(&k, "☐");
    k.mouse(x, y, "click");
    k.wait_text("☑ task", 3.0);
    k.wait_for("autosave", 4.0, |_| read(&home).contains("- [x] task"));
    let (x, y) = find(&k, "the other and");
    k.mouse_with(x + 1.0, y, "click", true, false, None);
    k.wait_for("following the link", 3.0, |k| header(k).contains("Other"));
    k.key(&["ctrl+-"]);
    k.wait_for("going back", 3.0, |k| header(k).contains("Home"));

    // The graph and files open over the rendered side, and esc gives it back.
    k.key(&["ctrl+g"]);
    k.wait_for("the graph drawer", 3.0, |k| k.has_image() && k.image().keys["c"] == "60");
    k.wait_text("Files", 3.0);
    assert!(!k.text().contains("See the other"));
    k.key(&["esc"]);
    k.wait_text("See the other and bold.", 3.0);

    // A wide window keeps the graph and files next to both.
    k.resize(200, 40);
    k.wait_for("the graph column", 3.0, |k| k.image().keys["c"] == "56");
    k.wait_text("See the other and bold.", 3.0);
    k.wait_text("Files", 3.0);
}

#[test]
fn a_link_to_a_heading_jumps_to_it() {
    let c = ctx();
    let filler = "line\n".repeat(60);
    let home = c.vault.join("Home.md");
    std::fs::write(&home, format!("# Home\n\n[[#Far away]] and [[Other#Back]]\n{filler}## Far away\n\nhere\n"))
        .unwrap();
    let other = c.vault.join("Other.md");
    std::fs::write(&other, format!("# Other\n{filler}## Back\n\nthere\n")).unwrap();
    let mut k = c.run();
    k.wait_text("[[#Far away]]", 5.0);
    k.key(&["home", "right", "right", "right", "ctrl+enter"]); // a heading in this note
    k.wait_text("## Far away", 3.0);
    k.type_text("!"); // the cursor is on the heading
    k.wait_for("autosave", 4.0, |_| read(&home).contains("## Far away!"));
    k.key(&["ctrl+home", "down", "down", "end", "left", "left", "ctrl+enter"]); // a heading in another note
    k.wait_for("following the link", 3.0, |k| header(k).contains("Other"));
    k.wait_text("## Back", 3.0);
    k.type_text("?");
    k.wait_for("autosave", 4.0, |_| read(&other).contains("## Back?"));
}

#[test]
fn a_footnote_jumps_to_where_it_is_written_and_back() {
    let c = ctx();
    let home = c.vault.join("Home.md");
    std::fs::write(&home, format!("# Home\n\nA claim.[^1]\n{}[^1]: The source.\n", "line\n".repeat(60))).unwrap();
    let mut k = c.run();
    k.wait_text("A claim.[^1]", 5.0);
    k.key(&["end", "left", "ctrl+enter"]);
    k.wait_text("[^1]: The source.", 3.0);
    k.type_text("!"); // the cursor is at the start of the footnote's text
    k.wait_for("autosave", 4.0, |_| read(&home).contains("[^1]: !The source."));
    k.key(&["home", "ctrl+enter"]); // and back to where it is referred to
    k.wait_text("A claim.[^1]", 3.0);
    k.type_text("?");
    k.wait_for("autosave", 4.0, |_| read(&home).contains("A claim.?[^1]"));
}

fn idea_in_tree(k: &FakeKitty) -> bool {
    k.lines()[23..].iter().any(|l| l.chars().take(60).collect::<String>().contains("Idea"))
}

#[test]
fn click_a_file_in_the_browser() {
    let c = ctx();
    let mut k = c.run();
    let (x, y) = find_left(&k, "Notes");
    k.mouse(x, y, "click"); // unfold the folder
    k.wait_for("the folder to open", 3.0, idea_in_tree);
    let (x, y) = find_left(&k, "Idea");
    k.mouse(x, y, "click");
    k.wait_for("Idea to open", 3.0, |k| header(k).contains("Idea"));
    assert!(header(&k).contains("Notes / Idea"));
}

#[test]
fn edits_that_cannot_be_saved_are_never_lost() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        return eprintln!("skipped: root can write to a read-only folder");
    }
    let c = ctx();
    let state = c.config.with_file_name("state");
    let env = vec![("XDG_STATE_HOME".to_string(), state.to_string_lossy().into_owned())];
    let mut k = c.run_with(Options { env, ..Options::default() });
    let mode = |m| std::fs::set_permissions(&c.vault, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o555); // saving writes a temp file next to the note, then renames it
    k.key(&["ctrl+end"]);
    k.type_text(" words nobody saved");
    k.wait_for("the save error", 5.0, |k| k.text().contains("Could not save"));
    // While it waits to retry, the app is idle, not spinning on the failing save (measured once
    // the graph has settled, so its animation doesn't count).
    k.settle(0.5);
    let cpu = k.cpu_seconds();
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert!(k.cpu_seconds() - cpu < 0.3, "busy while the save fails: {:.2}s", k.cpu_seconds() - cpu);
    let code = k.quit();
    mode(0o755);
    assert_ne!(code, 0, "quitting with edits that could not be saved is not a clean exit");
    assert_eq!(std::fs::read_to_string(c.vault.join("Home.md")).unwrap(), "# Home\n\nSee [[Other]].\n");
    let rescued: Vec<PathBuf> =
        std::fs::read_dir(state.join("lethyn/unsaved")).unwrap().flatten().map(|e| e.path()).collect();
    assert_eq!(rescued.len(), 1, "{rescued:?}");
    assert!(std::fs::read_to_string(&rescued[0]).unwrap().ends_with("words nobody saved\n"));
    let said = String::from_utf8_lossy(&k.raw()).into_owned();
    assert!(said.contains(&*rescued[0].to_string_lossy()), "the user is told where the text is");
}

#[test]
fn click_a_node_in_the_graph() {
    let c = ctx();
    std::fs::remove_file(c.vault.join("Notes/Idea.md")).unwrap(); // exactly two notes: see below
    let mut k = c.run();
    k.settle(0.6);
    let img = k.image();
    // The open note and its link to the other note are drawn in the accent colour: the link
    // ends under the other note's disc, so the accent pixel farthest from the open note is on
    // that disc's rim, and a little further along is its middle.
    let near: Vec<(usize, usize)> = img
        .pixels()
        .filter(|(_, _, p)| (0..3).map(|i| (p[i] as i32 - ACCENT[i]).abs()).sum::<i32>() < 40)
        .map(|(x, y, _)| (x, y))
        .collect();
    let (bw, bh) = (img.w / 12, img.h / 12);
    let bin = |x: usize, y: usize| ((x * bw / img.w).min(bw - 1), (y * bh / img.h).min(bh - 1));
    let mut hist = vec![0usize; bw * bh];
    for &(x, y) in &near {
        let (bx, by) = bin(x, y);
        hist[bx * bh + by] += 1;
    }
    let best = (0..hist.len()).max_by_key(|&i| (hist[i], std::cmp::Reverse(i))).unwrap();
    let (bx, by) = (best / bh, best % bh);
    let blob: Vec<&(usize, usize)> = near.iter().filter(|&&(x, y)| bin(x, y) == (bx, by)).collect();
    let ax = blob.iter().map(|p| p.0 as f64).sum::<f64>() / blob.len() as f64;
    let ay = blob.iter().map(|p| p.1 as f64).sum::<f64>() / blob.len() as f64;
    let d = |&&(x, y): &&(usize, usize)| (x as f64 - ax).hypot(y as f64 - ay);
    let far = near.iter().max_by(|a, b| d(a).total_cmp(&d(b))).unwrap();
    let len = d(&far);
    let (ox, oy) = (
        (far.0 as f64 + (far.0 as f64 - ax) / len * 4.0) as i64,
        (far.1 as f64 + (far.1 as f64 - ay) / len * 4.0) as i64,
    );
    k.mouse_with(0.0, 0.0, "move", false, false, Some((ox, oy)));
    k.mouse_with(0.0, 0.0, "click", false, false, Some((ox, oy)));
    k.wait_for("clicking the Other node", 3.0, |k| header(k).contains("Other"));
}

#[test]
fn drag_both_dividers() {
    let c = ctx();
    let mut k = c.run();
    k.mouse(60.0, 5.0, "press");
    k.mouse(40.0, 5.0, "drag");
    k.mouse(40.0, 5.0, "release");
    k.wait_for("the vertical divider to move", 3.0, |k| divider_col(k) == 40);
    k.wait_for("the graph to resize", 3.0, |k| k.image().keys["c"] == "40");
    k.mouse(10.0, 22.0, "press");
    k.mouse(10.0, 12.0, "drag");
    k.mouse(10.0, 12.0, "release");
    k.wait_for("the horizontal divider to move", 3.0, |k| k.line(12).contains("Files"));
    assert_eq!(k.image().keys["r"], "12");
}

#[test]
fn editor_mouse_click_double_click_select_and_ctrl_click() {
    let c = ctx();
    let mut k = c.run();
    let (x, y) = find_right(&k, "See");
    k.mouse(x + 1.0, y, "click"); // between "S" and "ee"
    k.type_text("X");
    k.wait_text("SXee [[Other]]", 5.0);
    k.key(&["backspace"]);
    k.mouse(x + 1.0, y, "click");
    k.mouse(x + 1.0, y, "click"); // double click selects the word
    k.type_text("Look at");
    k.wait_text("Look at [[Other]]", 5.0);
    k.mouse(x, y, "press");
    k.mouse(x + 4.0, y, "drag"); // drag-select "Look"
    k.mouse(x + 4.0, y, "release");
    k.type_text("Peek");
    k.wait_text("Peek at [[Other]]", 5.0);
    let (ox, oy) = find_right(&k, "Other]]");
    k.mouse_with(ox + 1.0, oy, "click", true, false, None);
    k.wait_for("ctrl+click to follow", 3.0, |k| header(k).contains("Other"));
}

#[test]
fn wheel_scrolls_the_editor() {
    let c = ctx();
    let long: Vec<String> = (0..200).map(|i| format!("line {i}")).collect();
    std::fs::write(c.vault.join("Long.md"), long.join("\n")).unwrap();
    let mut k = c.run();
    k.key(&["ctrl+p"]);
    k.type_text("Long");
    k.key(&["enter"]);
    k.wait_text("line 0", 5.0);
    k.mouse(80.0, 10.0, "wheeldown");
    k.mouse(80.0, 10.0, "wheeldown");
    k.wait_for("scrolling", 3.0, |k| !k.text().contains("line 0") && k.text().contains("line 6"));
}

#[test]
fn paste_and_copy_to_system_clipboard() {
    let c = ctx();
    let mut k = c.run();
    k.key(&["ctrl+end"]);
    k.paste("pasted\ntwo lines");
    k.wait_text("two lines", 5.0);
    k.key(&["ctrl+a", "ctrl+c"]);
    k.wait_text("Copied", 5.0);
    let raw = String::from_utf8_lossy(&k.raw()).into_owned();
    let osc = raw.rsplit("\x1b]52;c;").next().unwrap().split("\x1b\\").next().unwrap().to_string();
    let copied = base64::engine::general_purpose::STANDARD.decode(osc).unwrap();
    assert_eq!(String::from_utf8(copied).unwrap(), "# Home\n\nSee [[Other]].\npasted\ntwo lines");
}

#[test]
fn window_resize_relayouts() {
    let c = ctx();
    let mut k = c.run();
    k.resize(80, 24);
    k.wait_for("relayout after resize", 4.0, |k| divider_col(k) == 40);
    k.wait_for("a resized graph frame", 3.0, |k| k.image().keys["s"] == "400");
    assert!(k.text().contains("Files"));
    assert!(k.line(0).contains("Home"));
}

#[test]
fn inline_transport_when_shared_memory_is_unavailable() {
    let c = ctx();
    let mut k = c.run_with(Options { shm: false, ..Options::default() });
    k.wait_for("a frame", 5.0, |k| k.frames() > 0);
    let img = k.image();
    assert_eq!(k.transports(), ["direct"]);
    assert_eq!((img.keys["s"].as_str(), img.keys["c"].as_str()), ("300", "60")); // half resolution, same cells
    assert_eq!((img.w, img.h), (300, 220));
}

#[test]
fn leaving_the_window_clears_the_hover() {
    let c = ctx();
    let mut k = c.run();
    let (x, y) = find_left(&k, "Other");
    k.mouse(x, y, "move");
    k.wait_for("the hover underline", 3.0, |k| k.underlined(x as u16, y as u16));
    // kitty reports the leave at the pointer's last position, here still over the file.
    let (px, py) = (x as i64 * 10 + 6, y as i64 * 20 + 11);
    k.send(format!("\x1b[<288;{px};{py}M").as_bytes()); // LEAVE | MOTION
    k.wait_for("the hover to clear", 3.0, |k| !k.underlined(x as u16, y as u16));
    assert!(header(&k).contains("Home")); // the leave was not taken for a click or a drag
}

#[test]
fn cell_mouse_when_pixel_reporting_is_unavailable() {
    let c = ctx();
    let mut k = c.run_with(Options { pixel_mouse: false, ..Options::default() });
    let (x, y) = find_left(&k, "Other");
    k.mouse(x, y, "click");
    k.wait_for("a cell-coordinate click", 3.0, |k| header(k).contains("Other"));
}

#[test]
fn external_edit_reloads_the_open_note() {
    let c = ctx();
    let mut k = c.run();
    sleep(0.2);
    std::fs::write(c.vault.join("Home.md"), "# Home\n\nChanged elsewhere.\n").unwrap();
    k.wait_text("Changed elsewhere.", 5.0);
    k.wait_text("Reloaded", 2.0);
}

#[test]
fn export_picture_and_gif() {
    let c = ctx();
    // Small frames and GIFs: the layout settles after a number of frames, and a debug build on a
    // busy CI machine draws full-size ones (and encodes them) slowly.
    let settings = c.config.join("lethyn/lethyn.yml");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, "editor: {vim: false}\nexport: {gif_fps: 10, gif_max_width: 200}\n").unwrap();
    let mut k = c.run_with(Options { args: vec!["--scale".into(), "0.25".into()], ..Options::default() });
    k.key(&["f5"]);
    k.wait_for("the PNG", 3.0, |_| !c.files_in_out("png").is_empty());
    k.key(&["f6"]); // reheats the layout, and stops by itself once it settles
    k.wait_text("REC", 2.0);
    k.key(&["ctrl+end"]);
    k.type_text("[[Idea]]");
    k.wait_for("the recording to stop", 30.0, |k| !k.status().contains("REC"));
    k.wait_text("GIF saved", 30.0);
    assert_eq!(c.files_in_out("gif").len(), 1);
    assert!(k.text().contains("enter: open it · esc: close"), "{}", k.text());
    k.key(&["esc"]);
    k.wait_for("the box to close", 3.0, |k| !k.text().contains("GIF saved"));
    k.key(&["f6"]); // F6 again stops it early
    k.wait_text("REC", 2.0);
    sleep(0.5);
    k.key(&["f6"]);
    k.wait_for("the second GIF", 30.0, |_| c.files_in_out("gif").len() == 2);
    k.wait_text("GIF saved", 10.0);
}

#[test]
fn graph_and_files_focus_modes() {
    let c = ctx();
    let mut k = c.run();
    k.key(&["ctrl+g"]);
    k.wait_text("GRAPH", 5.0);
    k.key(&["l"]); // a graph key, not typed into the note
    k.key(&["esc"]);
    k.wait_for("leaving graph focus", 2.0, |k| !k.status().contains("GRAPH"));
    let line = k.line(4);
    assert!(!k.text().contains("lSee"));
    assert!(!line.split("See").next().unwrap().trim_matches(|c| c == '│' || c == ' ').contains('l'));
    k.key(&["ctrl+e"]);
    k.wait_text("FILES", 5.0);
    k.key(&["home", "enter"]); // first row is the Notes folder: unfolds
    k.wait_for("keyboard unfold", 3.0, idea_in_tree);
}

#[test]
fn help_overlay_and_wide_characters() {
    let c = ctx();
    std::fs::write(c.vault.join("Wide.md"), "# Wide\n\n日本語のノート and émoji ✓\n").unwrap();
    let mut k = c.run();
    k.key(&["f1"]);
    k.wait_for("the cheatsheet", 5.0, |k| k.overlay().is_some());
    k.key(&["x"]);
    k.wait_for("the cheatsheet to close", 2.0, |k| k.overlay().is_none());
    assert!(!k.line(4).contains('x')); // the key closed it and typed nothing
    k.key(&["ctrl+p"]);
    k.type_text("Wide");
    k.key(&["enter"]);
    k.wait_text("日本語のノート and émoji ✓", 5.0);
    let (_, y) = find_right(&k, "and");
    let cols: Vec<String> = (0..k.cols).map(|c| k.cell(c, y as u16).0).collect();
    let x = cols.iter().position(|c| c == "ト").unwrap();
    assert_eq!(cols[x + 1], ""); // wide chars take two cells
    assert_eq!(cols[x + 2..x + 6], [" ", "a", "n", "d"]);
}

#[test]
fn transparent_setting_from_the_config_file() {
    let c = ctx();
    let settings = c.config.join("lethyn/lethyn.yml");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(
        &settings,
        "editor: {vim: false}\ntransparent: true\ncolors:\n  status_bar: none\n  accent: \"#ff8800\"\n",
    )
    .unwrap();
    let mut k = c.run();
    k.settle(0.6);
    let img = k.image();
    assert_eq!(img.px(0, 0)[3], 0); // the window shows through the graph
    assert!(img.pixels().any(|(_, _, p)| p[3] == 255));
    let orange = [255, 136, 0];
    assert!(img.pixels().any(|(_, _, p)| (0..3).map(|i| (p[i] as i32 - orange[i]).abs()).sum::<i32>() < 30)); // open note
    let (x, y) = find_right(&k, "See");
    let (x, y) = (x as u16, y as u16);
    assert_eq!(k.cell(x, y).1, None);
    assert_eq!(k.cell(x - 2, y).1, None);
    assert_eq!(k.cell(1, k.rows - 1).1, None); // status bar
    assert_eq!(k.cell(k.cols - 1, k.rows - 1).1, None);
    assert_eq!(k.cell(2, 30).1, None); // file browser
}

#[test]
fn default_cells_are_painted() {
    let c = ctx();
    let k = c.run();
    let (x, y) = find_right(&k, "See");
    assert_eq!(k.cell(x as u16, y as u16).1, Some(BACKGROUND));
}

#[test]
fn holding_esc_shows_the_cheatsheet_until_it_is_let_go() {
    let c = ctx();
    let mut k = c.run();
    k.key(&["ctrl+g"]);
    k.wait_text("GRAPH", 5.0);
    k.key_down("esc");
    sleep(0.2);
    assert!(k.overlay().is_none()); // not held long enough yet
    k.wait_for("the cheatsheet", 10.0, |k| k.overlay().is_some());
    let sheet = k.overlay().unwrap();
    assert_eq!((sheet.w, sheet.h), (1200, 800)); // the whole window, in pixels
    assert_eq!((sheet.keys["c"].as_str(), sheet.keys["r"].as_str(), sheet.keys["z"].as_str()), ("120", "40", "1"));
    let corner = sheet.px(1, 1);
    assert!(corner[3] > 100 && corner[3] < 255, "the window shows dimmed through: {corner:?}");
    assert_eq!(sheet.px(600, 400)[3], 255); // the panel
    k.send(b"\x1b[27;1:2u"); // the key repeating
    k.key_up("esc");
    k.wait_for("the cheatsheet to close", 10.0, |k| k.overlay().is_none());
    sleep(0.2);
    assert!(k.status().contains("GRAPH")); // holding Esc did not also leave the graph
    k.key(&["esc"]); // a tap still does
    k.wait_for("leaving graph focus", 10.0, |k| !k.status().contains("GRAPH"));
    assert!(k.overlay().is_none());
}

#[test]
fn without_key_release_events_a_held_esc_still_shows_the_cheatsheet() {
    let c = ctx();
    let mut k = c.run_with(Options { key_events: false, ..Options::default() });
    // Holding the key: the same press repeats (every 50 ms here) for as long as it is held. The
    // sheet shows while they keep coming, so keep sending until it does (polling for a sheet
    // that comes and goes after a fixed few could miss it on a slow machine).
    let start = std::time::Instant::now();
    while k.overlay().is_none() {
        assert!(start.elapsed().as_secs_f64() < 5.0, "no cheatsheet after 5 s of Esc repeats");
        k.send(b"\x1b[27u");
        sleep(0.05);
    }
    k.wait_for("the cheatsheet to close once the repeats stop", 3.0, |k| k.overlay().is_none());
}

#[test]
fn new_folder_rename_and_trash_in_the_file_browser() {
    let c = ctx();
    let mut k = c.run();
    k.key(&["ctrl+e"]);
    k.wait_text("FILES", 5.0);
    k.key(&["home", "A"]); // the first row is the Notes folder
    k.wait_text("New folder in “Notes”", 3.0);
    k.type_text("Drafts");
    k.key(&["enter"]);
    k.wait_for("the new folder", 3.0, |_| c.vault.join("Notes/Drafts").is_dir());
    k.wait_for("the folder in the browser", 3.0, |k| k.text().contains("Drafts"));
    let (x, y) = find_left(&k, "Other");
    k.mouse(x, y, "click");
    k.wait_for("Other to open", 3.0, |k| header(k).contains("Other"));
    k.key(&["f2", "ctrl+u"]);
    k.type_text("Elsewhere");
    k.key(&["enter"]);
    k.wait_for("the rename", 3.0, |k| header(k).contains("Elsewhere"));
    let home = c.vault.join("Home.md");
    k.wait_for("the link to follow", 3.0, |_| read(&home).contains("[[Elsewhere]]"));
    assert!(!c.vault.join("Other.md").exists());
    k.key(&["ctrl+e"]);
    let (x, y) = find_left(&k, "Elsewhere");
    k.mouse(x, y, "click");
    k.key(&["ctrl+e", "d"]);
    k.wait_text("to .trash?", 3.0);
    k.key(&["y"]);
    k.wait_for("the note in .trash", 3.0, |_| c.vault.join(".trash/Elsewhere.md").exists());
    let in_browser =
        |k: &FakeKitty| k.lines()[23..].iter().any(|l| l.chars().take(60).collect::<String>().contains("Elsewhere"));
    k.wait_for("it to leave the browser", 3.0, |k| !in_browser(k));
}

#[test]
fn vim_mode_edits_saves_and_switches_panes() {
    let c = ctx();
    let settings = c.config.join("lethyn/lethyn.yml");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, "editor:\n  vim: true\n").unwrap();
    let mut k = c.run();
    k.wait_text("NORMAL", 5.0);
    assert!(String::from_utf8_lossy(&k.raw()).contains("\x1b[2 q")); // a block cursor
    k.type_text("dd"); // the cursor starts on the line after the title: "See [[Other]]."
    k.type_text("ggOTop");
    k.key(&["esc"]);
    k.wait_text("NORMAL", 3.0);
    k.type_text(":w");
    k.key(&["enter"]);
    let home = c.vault.join("Home.md");
    k.wait_for("the save", 3.0, |_| read(&home) == "Top\n# Home\n\n");
    k.key(&["super+g"]); // with vim, the app's shortcuts are on cmd
    k.wait_text("GRAPH", 3.0);
    k.key(&["super+g"]);
    k.wait_for("back in the editor", 3.0, |k| k.status().contains("NORMAL"));
    k.key(&["ctrl+w"]);
    k.type_text("h");
    k.wait_text("FILES", 3.0);
    k.key(&["ctrl+w"]);
    k.type_text("l");
    k.wait_for("back in the editor", 3.0, |k| k.status().contains("NORMAL"));
}

/// The rows of the editor's text column (right of the divider), trailing spaces trimmed.
fn right_rows(k: &FakeKitty) -> Vec<String> {
    let d = divider_col(k);
    k.lines().iter().map(|l| l.chars().skip(d + 1).collect::<String>().trim_end().to_string()).collect()
}

#[test]
fn live_preview_keeps_a_wide_table_on_its_grid_and_renders_nested_markdown() {
    let c = ctx();
    let note = "# Home\n\n| Name | Qty | Note |\n|:--|--:|:-:|\n| 日本語 | 1 | wide cell content that is very long and should be cut somewhere far |\n| ragged | 2 |\n\n**bold _italic_** and ~~gone **too**~~\n> > nested\n\nSetext\n==============\n";
    std::fs::write(c.vault.join("Home.md"), note).unwrap();
    let settings = c.config.join("lethyn/lethyn.yml");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, "editor: {view: live, vim: false}\n").unwrap();
    let mut k = c.run_with(Options { cols: 90, rows: 24, ..Options::default() });
    k.key(&["ctrl+g"]); // with the graph focused every line is rendered
    k.wait_text("GRAPH", 5.0);
    k.wait_text("bold italic and gone too", 5.0);
    let rows = right_rows(&k);
    let at =
        |text: &str| rows.iter().position(|r| r.contains(text)).unwrap_or_else(|| panic!("{text:?}\n{}", k.text()));
    let head = at("Name");
    // one row each, in a grid as wide as the text column
    assert!(rows[head].contains("│ Qty │") && rows[head + 1].contains("┼─────┼"), "{}", k.text());
    assert!(rows[head + 2].trim_start().starts_with("日本語") && rows[head + 2].ends_with('…'), "{}", k.text());
    assert!(rows[head + 3].trim_start().starts_with("ragged") && rows[head + 3].ends_with('│'), "{}", k.text());
    assert_eq!(rows[head + 4], "", "{}", k.text());
    assert!(!rows.iter().any(|r| r.trim() == "│"), "{}", k.text());
    assert!(
        rows[at("nested")].trim() == "│ │ nested" && rows[at("Setext") + 1].trim() == "==============",
        "{}",
        k.text()
    );

    // side by side: the rendered side keeps the grid too, in its own width
    k.key(&["esc", "f3", "3"]);
    k.wait_text("View: side by side", 5.0);
    let lines = k.lines();
    let y =
        lines.iter().position(|l| l.contains("日本語 ") && l.contains('…')).unwrap_or_else(|| panic!("{}", k.text()));
    assert!(lines[y + 1].contains("ragged") && lines[y - 1].contains('┼'), "{}", k.text());
}

#[test]
fn a_link_being_typed_never_splits_or_nests() {
    let c = ctx();
    let home = c.vault.join("Home.md");
    let mut k = c.run();
    k.wait_text("See [[Other]].", 5.0);
    k.key(&["ctrl+end"]);
    // after an alias the popup has closed: enter finishes the link instead of breaking it
    k.type_text("[[Oth|al");
    k.key(&["enter"]);
    k.type_text(" and [[[[");
    k.paste("Oth\ner");
    k.key(&["esc", "enter"]);
    k.type_text("!");
    let want = "# Home\n\nSee [[Other]].\n[[Oth|al]] and [[Oth er]]!";
    k.wait_for("autosave", 5.0, |_| read(&home) == want);
}

#[test]
fn the_quick_switcher_fits_a_narrow_window() {
    let c = ctx();
    std::fs::write(c.vault.join("A note with a name far too long for a narrow window.md"), "").unwrap();
    let mut k = c.run_with(Options { cols: 70, rows: 20, ..Options::default() });
    k.key(&["ctrl+p"]);
    k.type_text("aa");
    k.wait_text("+ Create “aa”", 3.0);
    let row = k.lines().into_iter().find(|l| l.contains("+ Create")).unwrap();
    assert!(row.contains("“aa”  ") && !row.contains("”shift"), "{row}"); // never runs into its key
    k.key(&["ctrl+u"]);
    k.type_text("far too");
    k.wait_text("A note with a name", 3.0);
    let row = k.lines().into_iter().find(|l| l.contains("A note with a name")).unwrap();
    assert!(row.trim_end().trim_end_matches('│').trim_end().ends_with('…'), "{row}");
    // a long query shows its end, where the typing is
    k.key(&["ctrl+u"]);
    k.paste("a query much longer than the box it is typed into, ending here");
    k.wait_text("ending here", 3.0);
    let row = k.lines().into_iter().find(|l| l.contains("› …")).unwrap_or_else(|| panic!("{}", k.text()));
    assert!(row.contains("ending here"), "{row}");
}

#[test]
fn the_cheatsheet_fits_a_small_window() {
    let c = ctx();
    let mut k = c.run_with(Options { cols: 30, rows: 10, ..Options::default() });
    k.key(&["f1"]);
    k.wait_for("the cheatsheet", 5.0, |k| k.overlay().is_some());
    let sheet = k.overlay().unwrap();
    assert_eq!((sheet.w, sheet.h), (300, 200));
    assert_eq!(sheet.px(150, 100)[3], 255); // the panel
    // with room around it on every side, not cut off at the bottom
    for (x, y) in [(150, 2), (150, 197), (2, 100), (297, 100)] {
        assert!(sheet.px(x, y)[3] < 255, "the panel reaches ({x}, {y})");
    }
}

#[test]
fn a_long_message_keeps_the_note_name_readable() {
    let c = ctx();
    let settings = c.config.join("lethyn/lethyn.yml");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, "editor: {autosave: 60, vim: false}\n").unwrap();
    let mut k = c.run();
    k.wait_text("See [[Other]].", 5.0);
    k.key(&["ctrl+end"]);
    k.type_text("mine");
    std::fs::write(c.vault.join("Home.md"), "# Home\n\ntheirs\n").unwrap();
    k.wait_text("Changed on disk", 10.0);
    // a 60-column pane: the message shows whole but for the middle of the copy's name
    let status: String = k.status().chars().skip(divider_col(&k) + 1).collect();
    let status = status.trim_end();
    assert!(
        status.starts_with(" Changed on disk: that version is “Home (confl…") && status.ends_with(")”"),
        "{status:?}"
    );
}

fn with_home(c: &Ctx, text: &str) -> PathBuf {
    let home = c.vault.join("Home.md");
    std::fs::write(&home, text).unwrap();
    home
}

fn with_settings(c: &Ctx, yaml: &str) {
    let settings = c.config.join("lethyn/lethyn.yml");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, yaml).unwrap();
}

#[test]
fn undo_memory_grows_with_the_edits_not_the_note() {
    let c = ctx();
    let big: String = (0..30_000).map(|i| format!("line {i} some words here [[Other]] **bold** `code`\n")).collect();
    with_home(&c, &big);
    let mut k = c.run();
    k.settle(0.3);
    let before = k.rss_mb();
    for i in 0..60 {
        k.type_text(&format!("w{i} ")); // two undo steps a word
    }
    k.wait_text("w59", 30.0);
    let grown = k.rss_mb() - before;
    assert!(grown < 100.0, "120 undo steps took {grown:.0} MB");
    k.key(&["ctrl+z", "ctrl+z"]);
    k.wait_for("the undo", 5.0, |k| !k.text().contains("w59") && k.text().contains("w58"));
}

#[test]
fn the_cursor_steps_over_whole_emoji_flags_and_accented_letters() {
    let c = ctx();
    let home = with_home(&c, "a👩\u{200d}💻b🇯🇵c\ne\u{301}x\n");
    let mut k = c.run();
    k.key(&["ctrl+home", "right", "right"]);
    k.type_text("X");
    k.wait_for("autosave", 4.0, |_| read(&home) == "a👩\u{200d}💻Xb🇯🇵c\ne\u{301}x\n");
    k.key(&["end", "left", "backspace"]); // the whole flag
    k.wait_for("autosave", 4.0, |_| read(&home) == "a👩\u{200d}💻Xbc\ne\u{301}x\n");
    k.key(&["down", "home", "right"]);
    k.type_text("Z");
    k.wait_for("autosave", 4.0, |_| read(&home) == "a👩\u{200d}💻Xbc\ne\u{301}Zx\n");
    // End on a row that wraps in the middle of a line of flags stops before a whole flag
    std::fs::write(&home, "🇯🇵".repeat(80)).unwrap();
    k.wait_text("Reloaded", 5.0);
    k.key(&["ctrl+home", "end"]);
    k.type_text("Y");
    k.wait_for("autosave", 4.0, |_| read(&home).contains("🇵Y🇯"));
}

#[test]
fn bidi_and_other_format_characters_show_as_a_replacement_glyph() {
    let c = ctx();
    with_home(&c, "# Home\n\nabc\u{202e}def\u{2066}g\u{200f}h\n");
    let mut k = c.run();
    // (the emulated screen drops U+FFFD, so look at what the app sent)
    let shown = |k: &FakeKitty| String::from_utf8_lossy(&k.raw()).contains("abc\u{fffd}def\u{fffd}g\u{fffd}h");
    k.wait_for("the replacement glyphs", 5.0, shown);
    let raw = String::from_utf8_lossy(&k.raw()).into_owned();
    for ch in ['\u{202e}', '\u{2066}', '\u{200f}'] {
        assert!(!raw.contains(ch), "{ch:?} sent to the terminal");
    }
}

#[test]
fn a_byte_order_mark_is_invisible_and_kept_on_save() {
    let c = ctx();
    let home = with_home(&c, "\u{feff}# Home\n\nbody [[Other]]\n");
    with_settings(&c, "editor: {view: live, vim: false}\n");
    let mut k = c.run();
    k.wait_text("body [[Other]]", 5.0); // the cursor starts below the title, so its line is raw
    let (x, y) = find_right(&k, "Home");
    assert_eq!(k.line(y as usize).chars().nth(x as usize - 1), Some(' '), "the title is a heading");
    assert!(!k.text().contains('\u{fffd}') && !k.text().contains("# Home"), "{}", k.text());
    k.type_text("!");
    k.wait_for("autosave", 4.0, |_| read(&home) == "\u{feff}# Home\n\nbody [[Other]]!\n");
}

#[test]
fn tab_indents_the_selected_lines_and_a_no_op_is_no_undo_step() {
    let c = ctx();
    let home = with_home(&c, "- a\n- b\n\nplain");
    let mut k = c.run();
    k.key(&["ctrl+end"]);
    k.type_text("Z");
    k.wait_for("autosave", 4.0, |_| read(&home) == "- a\n- b\n\nplainZ");
    k.key(&["shift+tab", "ctrl+z"]); // nothing to outdent: ctrl+z takes back the Z
    k.wait_for("autosave", 4.0, |_| read(&home) == "- a\n- b\n\nplain");
    k.key(&["ctrl+home", "shift+down", "tab"]); // the selection ends at the start of "- b"
    k.wait_for("autosave", 4.0, |_| read(&home) == "\t- a\n- b\n\nplain");
    k.key(&["ctrl+a", "tab"]);
    k.wait_for("autosave", 4.0, |_| read(&home) == "\t\t- a\n\t- b\n\n\tplain");
}

#[test]
fn vim_undo_takes_back_a_whole_insert_and_the_change_that_began_it() {
    let c = ctx();
    with_settings(&c, "editor:\n  vim: true\n");
    let mut k = c.run();
    k.wait_text("NORMAL", 5.0); // on "See [[Other]]."
    k.type_text("0iXY Z");
    k.wait_text("XY ZSee", 3.0);
    k.key(&["esc"]);
    k.wait_text("NORMAL", 3.0);
    k.type_text("u");
    k.wait_for("the undo", 3.0, |k| k.text().contains("See [[Other]].") && !k.text().contains("XY"));
    k.type_text("0cwQ");
    k.wait_text("Q [[Other]].", 3.0);
    k.key(&["esc"]);
    k.wait_text("NORMAL", 3.0);
    k.type_text("u");
    k.wait_for("the undo", 3.0, |k| k.text().contains("See [[Other]]."));
}

/// The bytes of a note file.
fn bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_default()
}

#[test]
fn a_windows_1252_note_is_edited_and_saved_in_windows_1252() {
    let c = ctx();
    let home = c.vault.join("Home.md");
    // smart quotes, an accent, the euro sign, and 0x81, which Windows-1252 leaves undefined
    let before = b"# Home\r\n\r\nIt\x92s caf\xe9, \x93quoted\x94 \x80 \x81 See [[Other]].\r\n".to_vec();
    std::fs::write(&home, &before).unwrap();
    let mut k = c.run();
    k.wait_text("It’s café, “quoted” €", 5.0);
    // 0x81 is a control character, drawn as a replacement glyph (which the emulated screen drops)
    assert!(String::from_utf8_lossy(&k.raw()).contains("€ \u{fffd} See "));
    k.wait_for("the notice", 3.0, |k| k.status().contains("Opened as Windows-1252"));
    k.key(&["ctrl+end"]);
    k.type_text("½ more");
    let mut after = [&before[..], b"\xbd more"].concat();
    k.wait_for("autosave", 4.0, |_| bytes(&home) == after);
    // A character Windows-1252 has no byte for is never dropped or replaced: the save waits.
    k.type_text(" 😀");
    k.wait_for("the save error", 5.0, |k| k.status().contains("Windows-1252 has no “😀” · F4 saves it as UTF-8"));
    assert_eq!(bytes(&home), after);
    k.key(&["backspace", "backspace"]);
    k.wait_for("nothing left to save", 3.0, |k| !header(k).contains('●')); // (the text on disk again)
    assert_eq!(bytes(&home), after);
    // Renaming the note it links to rewrites the link in Windows-1252, and nothing else.
    k.key(&["ctrl+p"]);
    k.type_text("Other");
    k.key(&["enter"]);
    k.wait_for("Other to open", 3.0, |k| header(k).contains("Other"));
    k.key(&["f2", "ctrl+u"]);
    k.type_text("Élan");
    k.key(&["enter"]);
    after = [&before[..before.len() - 12], b"[[\xc9lan]].\r\n\xbd more"].concat();
    k.wait_for("the link to follow", 3.0, |_| bytes(&home) == after);
}

#[test]
fn a_utf16_note_is_edited_and_saved_in_utf16() {
    let c = ctx();
    let home = c.vault.join("Home.md");
    let utf16 = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    std::fs::write(&home, utf16("\u{feff}# Home\r\n\r\n日本 See [[Other]].\r\n")).unwrap();
    let mut k = c.run();
    k.wait_text("日本 See [[Other]].", 5.0);
    k.wait_for("the notice", 3.0, |k| k.status().contains("Opened as UTF-16LE"));
    k.key(&["ctrl+end"]);
    k.type_text("😀 more");
    k.wait_for("autosave", 4.0, |_| bytes(&home) == utf16("\u{feff}# Home\r\n\r\n日本 See [[Other]].\r\n😀 more"));
}

/// A vim session on `text` (the cursor starts on the line below the title), saved with `:w`.
fn vim_on(c: &Ctx, text: &str) -> (FakeKitty, PathBuf) {
    with_settings(c, "editor:\n  vim: true\n");
    let home = with_home(c, text);
    let mut k = c.run();
    k.wait_text("NORMAL", 5.0);
    (k, home)
}

fn vim_save(k: &mut FakeKitty, home: &Path, want: &str) {
    k.type_text(":w");
    k.key(&["enter"]);
    k.wait_for("the save", 3.0, |_| read(home) == want);
}

#[test]
fn vim_star_searches_for_the_word_under_the_cursor_and_n_goes_on() {
    let c = ctx();
    let (mut k, home) = vim_on(&c, "# Home\n\nfoo bar\nbaz foo foobar\nfoo\n");
    k.type_text("0*x"); // the next whole foo, not foobar
    k.type_text("nx");
    vim_save(&mut k, &home, "# Home\n\nfoo bar\nbaz oo foobar\noo\n");
    k.type_text("#x"); // back to the one before
    vim_save(&mut k, &home, "# Home\n\nfoo bar\nbaz o foobar\noo\n");
}

#[test]
fn vim_marks_jump_back_to_their_line_or_place() {
    let c = ctx();
    let (mut k, home) = vim_on(&c, "# Home\n\none two\nthree\n");
    k.type_text("0wmaG`ax");
    vim_save(&mut k, &home, "# Home\n\none wo\nthree\n");
    k.type_text("ggOnew"); // a line above: the mark moves down with its line
    k.key(&["esc"]);
    k.wait_text("NORMAL", 3.0);
    k.type_text("G'ax");
    vim_save(&mut k, &home, "new\n# Home\n\nne wo\nthree\n");
}

#[test]
fn vim_macros_record_typed_text_and_play_it_again() {
    let c = ctx();
    let (mut k, home) = vim_on(&c, "# Home\n\none\ntwo\nthree\n");
    k.type_text("0qa");
    k.wait_text("recording @a", 3.0);
    k.type_text("A!");
    k.key(&["esc"]);
    k.type_text("jq");
    k.wait_for("the recording to end", 3.0, |k| k.status().contains("NORMAL") && !k.text().contains("recording"));
    k.type_text("2@a");
    vim_save(&mut k, &home, "# Home\n\none!\ntwo!\nthree!\n");
    k.type_text("u"); // the macro undoes as one step
    vim_save(&mut k, &home, "# Home\n\none!\ntwo\nthree\n");
}

#[test]
fn vim_replace_mode_types_over_the_text_and_backspace_puts_it_back() {
    let c = ctx();
    let (mut k, home) = vim_on(&c, "# Home\n\nabcdef\n");
    k.type_text("0RXY");
    k.wait_text("XYcdef", 3.0);
    assert!(k.status().contains("REPLACE"), "{}", k.status());
    assert!(String::from_utf8_lossy(&k.raw()).contains("\x1b[3 q")); // an underline cursor
    k.key(&["backspace"]);
    k.wait_text("Xbcdef", 3.0);
    k.type_text("Z");
    k.key(&["esc"]);
    k.wait_text("NORMAL", 3.0);
    vim_save(&mut k, &home, "# Home\n\nXZcdef\n");
    k.type_text("u"); // the whole session undoes as one step
    vim_save(&mut k, &home, "# Home\n\nabcdef\n");
}

#[test]
fn an_edit_keeps_every_line_s_own_ending() {
    let c = ctx();
    let home = c.vault.join("Home.md");
    // Windows, Unix and classic Mac line ends in one file, and a last line with none
    std::fs::write(&home, b"# Home\r\n\r\nSee [[Other]].\nunix\rmac\r\n\rwin\r\nlast").unwrap();
    let mut k = c.run();
    k.wait_text("See [[Other]].", 5.0);
    k.key(&["end"]);
    k.type_text("!");
    k.wait_for("autosave", 4.0, |_| bytes(&home) == b"# Home\r\n\r\nSee [[Other]].!\nunix\rmac\r\n\rwin\r\nlast");
    // a new line ends the way most lines in the file do (\r\n here); the last line still has none
    k.key(&["enter"]);
    k.type_text("new");
    k.key(&["ctrl+end"]);
    k.type_text(" line");
    let want = b"# Home\r\n\r\nSee [[Other]].!\nnew\r\nunix\rmac\r\n\rwin\r\nlast line";
    k.wait_for("autosave", 4.0, |_| bytes(&home) == want);
}

#[test]
fn a_note_its_encoding_cannot_hold_is_saved_as_utf8_when_the_user_says_so() {
    let c = ctx();
    let home = c.vault.join("Home.md");
    std::fs::write(&home, b"# Home\r\n\r\ncaf\xe9 See [[Other]].\nmac\rlast\r\n").unwrap();
    let mut k = c.run();
    k.wait_for("the notice", 5.0, |k| k.status().contains("Opened as Windows-1252 · F4 saves it as UTF-8"));
    k.key(&["down"]);
    k.key(&["end"]);
    k.type_text(" 😀");
    // the autosave can't: why, what to do and where fit the status bar of a 60-column pane
    k.wait_for("the save error", 5.0, |k| {
        k.status().contains("Windows-1252 has no “😀” · F4 saves it as UTF-8 · line 4")
    });
    let before = b"# Home\r\n\r\ncaf\xe9 See [[Other]].\nmac\rlast\r\n";
    assert_eq!(bytes(&home), before);
    // saving on purpose asks; no keeps the file as it was
    k.key(&["ctrl+s"]);
    k.wait_text("Save “Home” as UTF-8?", 3.0);
    assert!(k.text().contains("y save it as UTF-8 · n keep it"), "{}", k.text());
    assert!(k.text().contains("Windows-1252 has no “😀” (line 4)"), "{}", k.text());
    k.key(&["n"]);
    k.wait_for("the box to close", 3.0, |k| !k.text().contains("Save “Home” as UTF-8?"));
    assert_eq!(bytes(&home), before);
    // F4 asks too; yes writes UTF-8, every line keeping its own ending
    k.key(&["f4"]);
    k.wait_text("Save “Home” as UTF-8?", 3.0);
    assert!(k.text().contains("Windows-1252 has no “😀” (line 4)"), "{}", k.text());
    k.key(&["y"]);
    k.wait_for("the UTF-8 file", 3.0, |_| {
        bytes(&home) == "# Home\r\n\r\ncafé See [[Other]].\nmac 😀\rlast\r\n".as_bytes()
    });
    k.wait_for("the message", 3.0, |k| k.status().contains("Saved “Home” as UTF-8"));
    k.type_text("!");
    k.wait_for("autosave", 4.0, |_| bytes(&home) == "# Home\r\n\r\ncafé See [[Other]].\nmac 😀!\rlast\r\n".as_bytes());
    k.key(&["f4"]);
    k.wait_for("the message", 3.0, |k| k.status().contains("“Home” is UTF-8 already"));
}

#[test]
fn vim_set_fileencoding_saves_the_note_as_utf8() {
    let c = ctx();
    with_settings(&c, "editor:\n  vim: true\n");
    let home = c.vault.join("Home.md");
    std::fs::write(&home, b"# Home\r\n\r\ncaf\xe9\r\n").unwrap();
    let mut k = c.run();
    k.wait_text("NORMAL", 5.0);
    k.type_text("A ✓");
    k.key(&["esc"]);
    k.type_text(":w");
    k.key(&["enter"]);
    k.wait_text("Save “Home” as UTF-8?", 3.0);
    k.key(&["esc"]);
    k.type_text(":set fenc=utf-8");
    k.key(&["enter"]);
    k.wait_for("the UTF-8 file", 3.0, |_| bytes(&home) == "# Home\r\n\r\ncafé ✓\r\n".as_bytes());
}

#[test]
fn vim_marks_a_to_z_open_their_note_and_follow_it_when_renamed() {
    let c = ctx();
    let (mut k, _) = vim_on(&c, "# Home\n\none two\nthree\n");
    k.type_text("0wmA:e Other");
    k.key(&["enter"]);
    k.wait_text("Back to [[Home]].", 3.0);
    k.type_text("d'A"); // an operator doesn't reach into another note
    k.wait_for("the refusal", 3.0, |k| k.status().contains("Mark A is in another note"));
    k.type_text("`Ax"); // opens Home, at the mark
    k.wait_text("one wo", 3.0);
    k.key(&["ctrl+o"]); // and back
    k.wait_text("Back to [[Home]].", 3.0);
    k.key(&["ctrl+i"]);
    k.wait_text("one wo", 3.0);
    k.type_text(":rename Start");
    k.key(&["enter"]);
    k.wait_for("the rename", 3.0, |k| k.status().contains("Renamed"));
    k.type_text(":e Other");
    k.key(&["enter"]);
    k.wait_text("Back to [[Start]].", 3.0);
    k.type_text("'Ax"); // the mark went with its note: to the start of its line
    let start = c.vault.join("Start.md");
    vim_save(&mut k, &start, "# Home\n\nne wo\nthree\n");
}

#[test]
fn vim_special_marks_and_gv_find_the_last_change_selection_and_insert() {
    let c = ctx();
    let (mut k, home) = vim_on(&c, "# Home\n\none two three\nfour\n");
    k.type_text("0wve");
    k.key(&["esc"]);
    k.type_text("0gvd"); // the selection again
    vim_save(&mut k, &home, "# Home\n\none  three\nfour\n");
    k.type_text("G`.x"); // back to the last change
    vim_save(&mut k, &home, "# Home\n\none three\nfour\n");
    k.type_text("0iX");
    k.key(&["esc"]);
    k.type_text("G`^x"); // where insert mode was left
    vim_save(&mut k, &home, "# Home\n\nXne three\nfour\n");
    k.type_text("jyyG`]x"); // the end of the last yank
    vim_save(&mut k, &home, "# Home\n\nXne three\nfou\n");
}

#[test]
fn vim_at_colon_repeats_the_last_command_line() {
    let c = ctx();
    let (mut k, home) = vim_on(&c, "# Home\n\none\ntwo\nthree\n");
    k.type_text(":4");
    k.key(&["enter"]);
    k.type_text("gg@:xG@@x"); // @@ repeats it again (until the next command line, like `:w`)
    vim_save(&mut k, &home, "# Home\n\none\no\nthree\n");
}

#[test]
fn vim_arrow_keys_in_replace_mode_move_and_start_a_new_change() {
    let c = ctx();
    let (mut k, home) = vim_on(&c, "# Home\n\nabcdef\n");
    k.type_text("0RXY");
    k.key(&["left"]);
    k.type_text("Z");
    k.key(&["end"]);
    k.type_text("!");
    k.key(&["esc"]);
    k.wait_text("NORMAL", 3.0);
    vim_save(&mut k, &home, "# Home\n\nXZcdef!\n");
    k.type_text("u"); // the text typed after the last move
    vim_save(&mut k, &home, "# Home\n\nXZcdef\n");
    k.type_text("u");
    vim_save(&mut k, &home, "# Home\n\nXYcdef\n");
    k.type_text("0RQ");
    k.key(&["right"]);
    k.key(&["backspace"]); // before where typing began again: it only moves
    k.key(&["backspace"]);
    k.key(&["esc"]);
    k.wait_text("NORMAL", 3.0);
    vim_save(&mut k, &home, "# Home\n\nQYcdef\n");
}

#[test]
fn vim_redo_puts_the_cursor_at_the_start_of_the_change() {
    let c = ctx();
    let (mut k, home) = vim_on(&c, "# Home\n\none two\nthree\n");
    k.type_text("0wiXY");
    k.key(&["esc"]);
    k.type_text("u");
    k.key(&["ctrl+r"]);
    k.type_text("x"); // on the X, where the insert began, as in nvim
    vim_save(&mut k, &home, "# Home\n\none Ytwo\nthree\n");
    k.type_text("0ddpu");
    k.key(&["ctrl+r"]);
    k.type_text("x"); // where the put was made from
    vim_save(&mut k, &home, "# Home\n\nhree\none Ytwo\n");
}

#[test]
fn vim_dollar_keeps_to_line_ends_and_visual_mode_takes_the_line_break() {
    let c = ctx();
    let (mut k, home) = vim_on(&c, "# Home\n\nabc def\nxy\nlast one\n");
    k.type_text("$jjx"); // after `$`, j goes to the end of each line
    vim_save(&mut k, &home, "# Home\n\nabc def\nxy\nlast on\n");
    k.type_text("2k$vjd"); // onto a shorter line: past its end, so the line break goes too
    vim_save(&mut k, &home, "# Home\n\nabc delast on\n");
    k.type_text("u");
    vim_save(&mut k, &home, "# Home\n\nabc def\nxy\nlast on\n");
    k.type_text("0wddux"); // undo comes back to the first non-blank, as in vim
    vim_save(&mut k, &home, "# Home\n\nbc def\nxy\nlast on\n");
}

#[test]
fn vim_space_and_backspace_go_on_to_other_lines_and_gj_moves_by_screen_rows() {
    let c = ctx();
    let long = "word ".repeat(60);
    let (mut k, home) = vim_on(&c, &format!("# Home\n\nab\ncd\n{long}\nnext\n"));
    k.type_text("$ x"); // space at the end of a line: on to the next one
    vim_save(&mut k, &home, &format!("# Home\n\nab\nd\n{long}\nnext\n"));
    k.key(&["backspace"]); // and back
    k.type_text("x");
    vim_save(&mut k, &home, &format!("# Home\n\na\nd\n{long}\nnext\n"));
    k.type_text("jj0gjx"); // one row down on the screen, in the same long line
    k.type_text(":w");
    k.key(&["enter"]);
    k.wait_for("the save", 3.0, |_| read(&home).lines().nth(4).is_some_and(|l| l.len() == long.len() - 1));
    let text = read(&home);
    assert!(text.lines().nth(4).unwrap().starts_with("word word"), "{text}");
    assert!(text.ends_with("\nnext\n"), "{text}");
    k.type_text("0wviwiwd"); // iw again on a selection: on over the white space after the word
    vim_save(&mut k, &home, &text.replacen("word word ", "word ", 1));
}

/// The background of the cell where `text` starts in the editor (and the cell's row).
fn bg_at(k: &FakeKitty, text: &str) -> Option<[u8; 3]> {
    let (x, y) = find_right(k, text);
    k.cell(x as u16, y as u16).1
}

const MATCH: Option<[u8; 3]> = Some([92, 76, 34]);
const CURRENT: Option<[u8; 3]> = Some([220, 190, 90]);

#[test]
fn vim_mode_is_the_default() {
    let c = ctx();
    std::fs::remove_file(c.config.join("lethyn/lethyn.yml")).unwrap();
    let mut k = c.run();
    k.wait_text("NORMAL", 5.0);
    k.wait_text("cmd+p opens notes", 3.0);
}

#[test]
fn ctrl_f_finds_in_the_note_without_vim() {
    let c = ctx();
    with_home(&c, "# Home\n\nfoo one\nbar Foo two\nlast foo\n");
    let mut k = c.run();
    k.wait_text("foo one", 5.0); // the cursor at the end of "foo one"
    k.key(&["ctrl+f"]);
    k.wait_for("the find bar", 3.0, |k| k.status().contains(" FIND "));
    k.type_text("foo");
    // the cursor goes to the next match as it is typed, case ignored; every match shows
    k.wait_for("the count", 3.0, |k| k.status().contains("2 of 3"));
    assert_eq!(bg_at(&k, "Foo two"), CURRENT);
    assert_eq!(bg_at(&k, "foo one"), MATCH);
    k.key(&["down"]);
    k.wait_for("the next match", 3.0, |k| k.status().contains("3 of 3"));
    k.key(&["ctrl+f"]);
    k.wait_for("round to the top", 3.0, |k| k.status().contains("1 of 3 · from the top"));
    k.key(&["up"]);
    k.wait_for("back round", 3.0, |k| k.status().contains("3 of 3 · from the bottom"));
    k.key(&["enter"]); // the bar closes on that match, and its matches go
    k.wait_for("the cursor on it", 3.0, |k| k.status().contains("Ln 5, Col 6") && !k.status().contains("FIND"));
    assert_eq!(bg_at(&k, "foo one"), Some([30, 30, 30]));
    // again: the last search, selected (typing replaces it); enter goes to the next match
    k.key(&["ctrl+f"]);
    k.wait_for("the last search", 3.0, |k| k.status().contains(" FIND  foo") && k.status().contains("1 of 3"));
    let status = k.status();
    let x = status[..status.find(" FIND  foo").unwrap()].chars().count() + 7;
    assert_eq!(k.cell(x as u16, k.lines().len() as u16 - 1).1, Some([60, 50, 98])); // selected
    k.key(&["enter"]);
    k.wait_for("the first match", 3.0, |k| k.status().contains("Ln 3, Col 1"));
    // nothing found: the cursor stays; esc closes the bar where the find began
    k.key(&["ctrl+f"]);
    k.type_text("two");
    k.wait_for("two", 3.0, |k| k.status().contains("1 of 1"));
    k.type_text("x");
    k.wait_for("no match", 3.0, |k| k.status().contains("No match"));
    k.key(&["backspace", "esc"]);
    k.wait_for("the cursor back", 3.0, |k| k.status().contains("Ln 3, Col 1") && !k.status().contains("FIND"));
}

#[test]
fn vim_searches_show_their_matches_and_share_the_last_search() {
    let c = ctx();
    let (mut k, _) = vim_on(&c, "# Home\n\nfoo one\nbar Foo two\nlast foo\n");
    k.key(&["ctrl+f"]); // ctrl+f is the find bar with vim too
    k.wait_for("the find bar", 3.0, |k| k.status().contains(" FIND "));
    k.type_text("foo");
    k.key(&["enter"]);
    // as after `/foo`: the matches stay lit, and the status says where the cursor is in them
    k.wait_for("the search count", 3.0, |k| k.status().contains("/foo 2 of 3") && k.status().contains("Ln 4, Col 5"));
    assert_eq!(bg_at(&k, "Foo two"), CURRENT);
    assert_eq!(bg_at(&k, "foo one"), MATCH);
    k.type_text("n");
    k.wait_for("n", 3.0, |k| k.status().contains("/foo 3 of 3"));
    k.type_text("n");
    k.wait_for("n round", 3.0, |k| k.status().contains("/foo 1 of 3 · from the top"));
    k.type_text("N");
    k.wait_for("N round", 3.0, |k| k.status().contains("/foo 3 of 3 · from the bottom"));
    k.key(&["esc"]); // Esc in normal mode puts the matches out
    k.wait_for("no matches lit", 3.0, |k| !k.status().contains("/foo"));
    assert_eq!(bg_at(&k, "foo one"), Some([30, 30, 30]));
    // `/` shows where it would go as it is typed, and the count; Esc stays put
    k.type_text("/two");
    k.wait_for("the search typed", 3.0, |k| k.status().contains("/two") && k.status().contains("1 of 1"));
    assert_eq!(bg_at(&k, "two"), CURRENT);
    k.key(&["esc"]);
    k.wait_for("the search dropped", 3.0, |k| !k.status().contains("two"));
    k.type_text("iQ"); // the cursor is where it was
    k.wait_text("last Qfoo", 3.0);
    k.key(&["esc"]);
    k.type_text("?bar");
    k.key(&["enter"]);
    k.wait_for("the search", 3.0, |k| k.status().contains("Ln 4, Col 1") && k.status().contains("?bar 1 of 1"));
    // the find bar starts with vim's last search
    k.key(&["ctrl+f"]);
    k.wait_for("the last search", 3.0, |k| k.status().contains(" FIND  bar"));
    k.key(&["esc"]);
    k.wait_for("closed", 3.0, |k| !k.status().contains("FIND") && k.status().contains("Ln 4, Col 1"));
}

/// The highlight behind ==marked text==, and behind the matches of a search.
const MARKED: [u8; 3] = [220, 190, 90];

/// The row on screen that contains `text`, and where in it (in cells).
fn row_with(k: &FakeKitty, text: &str) -> (usize, usize) {
    let lines = k.lines();
    let y = lines.iter().position(|l| l.contains(text)).unwrap_or_else(|| panic!("no “{text}” in\n{}", k.text()));
    (y, lines[y][..lines[y].find(text).unwrap()].chars().count())
}

#[test]
fn ctrl_t_searches_the_text_of_every_note_and_opens_a_line() {
    let c = ctx();
    std::fs::write(c.vault.join("Notes/Idea.md"), "# Idea\n\nGo back home.\n").unwrap();
    let mut k = c.run();
    k.key(&["ctrl+t"]);
    k.wait_text("Search the text of every note…", 3.0);
    k.type_text("back");
    k.wait_text("2 lines in 2 notes", 3.0);
    // the folders' notes first, as in the file browser; the match highlighted
    let (y, x) = row_with(&k, "Notes/Idea  3  Go back home.");
    let (y2, x2) = row_with(&k, "Other       3  Back to [[Home]].");
    assert!(y2 == y + 1 && x2 == x, "{}", k.text());
    let at = (x + "Notes/Idea  3  Go ".len()) as u16;
    for i in 0..4 {
        assert_eq!(k.cell(at + i, y as u16).1, Some(MARKED), "{}", k.text());
    }
    assert_ne!(k.cell(at + 4, y as u16).1, Some(MARKED));
    k.key(&["down", "enter"]);
    k.wait_for("Other at the match", 3.0, |k| header(k).contains("Other") && k.status().contains("Ln 3, Col 1"));
    k.key(&["ctrl+alt+left"]);
    k.wait_for("back home", 3.0, |k| header(k).contains("Home") && !k.text().contains("2 lines"));
}

#[test]
fn ctrl_t_in_vim_mode_and_n_goes_on() {
    let c = ctx();
    let settings = c.config.join("lethyn/lethyn.yml");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, "editor:\n  vim: true\n").unwrap();
    std::fs::write(c.vault.join("Other.md"), "# Other\n\nan Apple\napple pie\nmore apples\n").unwrap();
    // wide: the status bar has room for the cursor's place beside the welcome message
    let mut k = c.run_with(Options { cols: 240, ..Options::default() });
    k.wait_text("NORMAL", 5.0);
    k.key(&["ctrl+t"]);
    k.type_text("apple");
    k.wait_text("3 lines in 1 note", 3.0);
    k.key(&["enter"]);
    k.wait_for("the first match", 3.0, |k| header(k).contains("Other") && k.status().contains("Ln 3, Col 4"));
    k.type_text("n");
    k.wait_for("the next one", 3.0, |k| k.status().contains("Ln 4, Col 1"));
    k.type_text("n");
    k.wait_for("and the next", 3.0, |k| k.status().contains("Ln 5, Col 6"));
}

#[test]
fn the_text_search_fits_a_narrow_window() {
    let c = ctx();
    let long = "word ".repeat(40);
    std::fs::write(c.vault.join("Notes/A note with a long name.md"), format!("{long}needle {long}\n")).unwrap();
    let mut k = c.run_with(Options { cols: 70, rows: 16, ..Options::default() });
    k.key(&["ctrl+t"]);
    k.type_text("needle");
    k.wait_text("1 line", 3.0);
    let (y, _) = row_with(&k, "…needle");
    let row = |y: usize| k.lines()[y].chars().skip(divider_col(&k) + 1).collect::<String>();
    // too narrow for a column of notes beside the text: the note on a row of its own above its
    // hits, which keep the width for the line number and the text (cut on the right)
    assert!(row(y - 1).starts_with("     A note with a long name  "), "{}", k.text());
    assert!(row(y).starts_with("     1  …needle word word wo…  "), "{}", k.text());
    let (_, bx) = row_with(&k, "› needle");
    let panel = k.cell(bx as u16 - 2, y as u16).1;
    assert!(panel.is_some() && panel != Some(MARKED), "{panel:?} at {bx} {y}\n{}", k.text());
    k.key(&["esc"]);
    k.wait_for("closed", 3.0, |k| !k.text().contains("needle"));
}

#[test]
fn pane_titles_and_hints_shorten_by_whole_words_in_a_narrow_window() {
    let c = ctx();
    // the narrowest window with the files beside the editor: 16 columns
    let mut k = c.run_with(Options { cols: 47, rows: 14, ..Options::default() });
    k.wait_for("the first frame", 5.0, |k| k.text().contains(" Files ") && k.status().contains("hold Esc"));
    // "── Files 34 ──": the count alone, a space before the rule, no word cut
    let line = k.lines().into_iter().find(|l| l.contains(" Files ")).expect("the files header");
    let after = line.split(" Files ").nth(1).unwrap();
    let count = after.split(' ').next().unwrap();
    assert!(!count.is_empty() && count.chars().all(|ch| ch.is_ascii_digit()), "{line}");
    assert!(after[count.len()..].starts_with(" ─"), "{line}");
    // the welcome message by its whole first clause
    assert!(k.status().trim_end().ends_with("hold Esc for all keys"), "{}", k.status());
    drop(k);
    let k = c.run_with(Options { cols: 200, ..Options::default() });
    assert!(k.status().contains("ctrl+p opens notes · ctrl+t searches them ·"), "{}", k.status());
}

/// The screen as one string, row by row between bars, for a failure message.
fn screen(k: &FakeKitty) -> String {
    k.lines().iter().map(|l| format!("|{l}|\n")).collect()
}

#[test]
fn a_narrow_window_opens_the_graph_and_files_as_a_drawer_over_the_editor() {
    let c = ctx();
    std::fs::write(c.vault.join("Other.md"), "# Other\n\nBack to [[Home]].\nan apple a day\n").unwrap();
    let mut k = c.run_with(Options { cols: 28, rows: 12, ..Options::default() });
    k.wait_for("the note", 5.0, |k| k.line(4).starts_with("   See [[Other]]."));
    // too narrow for the files beside the editor: the editor has the window, and no graph shows
    assert!(header(&k).starts_with("  ‹ ›  Home "), "{}", screen(&k));
    assert!(!k.text().contains('│') && !k.text().contains("Files"), "{}", screen(&k));
    assert!(!k.graph_shown());
    // ctrl+e: the graph above the files, over all of it but the status bar
    k.key(&["ctrl+e"]);
    k.wait_for("the drawer", 5.0, |k| k.graph_shown() && k.text().contains("Files 3 notes"));
    let (y, x) = row_with(&k, "── Files 3 notes ─");
    assert_eq!((y, x), (6, 0), "{}", screen(&k));
    assert!(k.line(6).ends_with("───"), "{}", screen(&k));
    let img = k.image();
    assert_eq!((img.keys["c"].as_str(), img.keys["r"].as_str()), ("28", "6"));
    assert!(k.status().starts_with("  FILES  "), "{}", screen(&k));
    assert!((0..6).all(|y| k.line(y).trim().is_empty()), "{}", screen(&k)); // the graph's place
    // esc: the editor again, and the graph taken down
    k.key(&["esc"]);
    k.wait_for("the editor", 5.0, |k| header(k).contains("Home") && !k.graph_shown());
    assert!(!k.text().contains("Files"), "{}", screen(&k));
    // a question from the files shows over the editor, then the files are back
    k.key(&["ctrl+e"]);
    k.wait_text("Files 3 notes", 5.0);
    k.key(&["r"]);
    k.wait_for("the rename box", 5.0, |k| k.text().contains("Rename “Home”") && !k.graph_shown());
    assert!(header(&k).contains("Home") && !k.text().contains("Files"), "{}", screen(&k));
    assert_eq!(row_with(&k, "Rename “Home”"), (3, 4), "{}", screen(&k)); // a box with room around it
    assert!(k.line(5).trim_end().ends_with("enter: ok"), "{}", screen(&k)); // its keys by whole clauses
    k.key(&["esc"]);
    k.wait_for("the drawer again", 5.0, |k| k.graph_shown() && k.text().contains("Files 3 notes"));
    // a click on a note opens it, and the drawer closes
    let (y, x) = row_with(&k, "Other");
    k.mouse(x as f64 + 1.0, y as f64, "click");
    k.wait_for("Other open", 5.0, |k| header(k).contains("Other") && !k.graph_shown());
    // ctrl+t: its box has the width it needs
    k.key(&["ctrl+t"]);
    k.type_text("apple");
    k.wait_text("an apple a day", 5.0);
    assert!(k.text().contains("› apple") && k.text().contains("1 line"), "{}", screen(&k));
}

#[test]
fn resizing_across_the_narrow_width_moves_the_graph_and_files() {
    let c = ctx();
    let mut k = c.run_with(Options { cols: 120, rows: 30, ..Options::default() });
    k.key(&["ctrl+e"]);
    k.wait_for("the files", 5.0, |k| k.status().contains("FILES"));
    let wide = divider_col(&k);
    // narrower than 16 + 1 + 30 columns: a drawer the window's width, while the files have focus
    k.resize(46, 14);
    k.wait_for("the drawer", 5.0, |k| k.lines().iter().any(|l| l.starts_with("── Files 3 notes") && l.ends_with('─')));
    assert!(!k.text().contains('│'), "{}", screen(&k));
    k.wait_for("the graph the window's width", 5.0, |k| k.graph_shown() && k.image().keys["c"] == "46");
    k.key(&["esc"]);
    k.wait_for("the editor", 5.0, |k| header(k).starts_with("  ‹ ›  Home") && !k.graph_shown());
    // one column more: side by side again, the narrowest it goes
    k.resize(47, 14);
    k.wait_for("the files beside the editor", 5.0, |k| k.graph_shown() && k.line(2).contains('│'));
    assert_eq!(divider_col(&k), 16, "{}", screen(&k));
    k.resize(120, 30);
    k.wait_for("wide again", 5.0, |k| k.line(2).chars().position(|c| c == '│') == Some(wide));
    assert!(k.graph_shown());
}

#[test]
fn vim_keys_open_and_close_the_drawer_in_a_narrow_window() {
    let c = ctx();
    std::fs::write(c.config.join("lethyn/lethyn.yml"), "editor: {vim: true}\n").unwrap();
    let mut k = c.run_with(Options { cols: 28, rows: 12, ..Options::default() });
    k.wait_text("NORMAL", 5.0);
    k.key(&["ctrl+w", "h"]);
    k.wait_for("the files", 5.0, |k| k.graph_shown() && k.status().contains("FILES"));
    k.key(&["ctrl+w", "l"]);
    k.wait_for("the editor", 5.0, |k| !k.graph_shown() && k.status().contains("NORMAL"));
    k.key(&["super+g"]);
    k.wait_for("the graph", 5.0, |k| k.graph_shown() && k.status().contains("GRAPH"));
    k.key(&["esc"]);
    k.wait_for("the editor", 5.0, |k| !k.graph_shown() && header(k).contains("Home"));
    // vim's search line keeps its badge and what is typed; the count goes shorter
    k.type_text("/ee");
    k.wait_for("the search", 5.0, |k| k.status().contains("/ee"));
    let status = k.status();
    assert!(status.starts_with("  NORMAL  /ee ") && status.trim_end().ends_with("1 of 1"), "{status}");
}

#[test]
fn boxes_and_bars_read_in_a_tiny_window() {
    let c = ctx();
    let mut k = c.run_with(Options { cols: 20, rows: 10, ..Options::default() });
    // the find bar: its badge and the query first, the count as it fits
    k.key(&["ctrl+f"]);
    k.type_text("ee");
    k.wait_for("the count", 5.0, |k| k.status().contains("1 of 1"));
    assert_eq!(k.status(), "  FIND  ee   1 of 1 ");
    k.key(&["esc"]);
    // the switcher takes the window's width
    k.key(&["ctrl+p"]);
    k.type_text("ot");
    k.wait_text("Other", 5.0);
    let (y, x) = row_with(&k, "› ot");
    assert_eq!((y, x), (3, 2), "{}", screen(&k));
    assert!(k.lines()[4].starts_with("   Other"), "{}", screen(&k));
    k.key(&["esc"]);
    // a question shortens its keys by whole clauses
    k.key(&["f2"]);
    k.wait_text("Rename “Home”", 5.0);
    assert!(k.text().contains("  enter: ok  ") && !k.text().contains("esc: c"), "{}", screen(&k));
    k.key(&["esc"]);
    // the views: the ones that do not fit go without their descriptions
    k.key(&["f3"]);
    k.wait_text("Side by side", 5.0);
    assert!(!k.text().contains("raw |") && !k.text().contains("1 2 3"), "{}", screen(&k));
}
