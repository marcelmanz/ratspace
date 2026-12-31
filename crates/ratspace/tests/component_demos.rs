//! Regenerate the docs with the real built-ins. Run from the repository root with
//! cargo test -p ratspace --test component_demos -- --ignored
#[path = "component_demos/fixture.rs"]
mod fixture;

use KeyCode::*;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::{buffer::Buffer, style::Color};
use ratspace_component::protocol::{self, Request};
use serde_json::{Value, json};
use std::{fs, io::Write, process::Stdio, sync::mpsc, thread, time::Duration};

fn color(c: Color) -> String {
    match c {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        Color::Reset => String::new(),
        Color::LightRed => "#f14c4c".into(),
        _ => panic!("unhandled component color {c:?}"),
    }
}

#[derive(Default)]
struct Book {
    styles: Vec<Value>,
    rows: Vec<Value>,
    frames: Value,
}

fn index(list: &mut Vec<Value>, v: Value) -> usize {
    if let Some(i) = list.iter().position(|x| *x == v) {
        return i;
    }
    list.push(v);
    list.len() - 1
}

impl Book {
    fn record(
        &mut self,
        workspace: &fixture::Workspace,
        name: &str,
        width: u16,
        height: u16,
        steps: &[(&str, &[KeyCode])],
    ) {
        let mut child = workspace
            .command(name)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut reader = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut scratch = vec![];
            while let Ok(update) = protocol::read_frame(&mut reader, &mut scratch) {
                if tx.send(update).is_err() {
                    break;
                }
            }
        });
        let mut grid = None;
        let mut image = None;
        let mut send = |event| {
            writeln!(
                child.stdin.as_mut().unwrap(),
                "{}",
                serde_json::to_string(&Request::Input(event)).unwrap()
            )
            .unwrap()
        };
        send(Event::Resize(width, height));
        for &(state, keys) in steps {
            if state == "passed" {
                fs::write(workspace.root.path().join("fixed"), "").unwrap()
            }
            for &key in keys {
                send(Event::Key(KeyEvent::new(key, KeyModifiers::empty())));
            }
            let mut timeout = 3000;
            while let Ok(mut update) = rx.recv_timeout(Duration::from_millis(timeout)) {
                if let Some(new) = update.image.take() {
                    if name == "notifications"
                        && let Some(im) = &new
                    {
                        let mut pixels = im.pixels.to_vec();
                        for pixel in pixels.as_chunks_mut::<4>().0 {
                            let alpha = u16::from(pixel[3]);
                            for c in &mut pixel[..3] {
                                if let Some(value) = (u16::from(*c) * 255).checked_div(alpha) {
                                    *c = value.min(255) as u8;
                                }
                            }
                        }
                        image::save_buffer(
                            format!("../../website/demo/banner-{width}.png"),
                            &pixels,
                            im.width.into(),
                            im.height.into(),
                            image::ColorType::Rgba8,
                        )
                        .unwrap();
                    }
                    image =
                        new.map(|im| json!([im.area.x, im.area.y, im.area.width, im.area.height]))
                }
                update.apply(&mut grid).unwrap();
                timeout = match name {
                    "watcher" => 500,
                    "runner" => 100,
                    "window-capture" | "remotes" => 350,
                    _ => 30,
                };
            }
            assert_ne!(timeout, 3000, "missing update for {name}/{state}");
            let buf: &Buffer = grid.as_ref().unwrap();
            let text: String = buf.content.iter().map(|c| c.symbol()).collect();
            assert!(!text.contains("invalid type"), "{name}/{state}: {text}");
            if name == "remotes" && state == "linked" {
                assert!(
                    text.contains("✓ server logs") && text.contains("Imported"),
                    "{text}"
                );
            }
            if name == "notifications" {
                assert_eq!(image.is_some(), state == "settings", "{state}: {text}");
            }
            if name == "window-capture" {
                assert!(image.is_some(), "{text}")
            }
            if name == "watcher" && state == "edit" {
                assert!(text.contains("3 matches"), "{text}")
            }
            let lines = buf
                .content
                .chunks_exact(width as usize)
                .map(|row| self.record_row(workspace, row))
                .collect::<Vec<_>>();
            self.frames[name][width.to_string()][state] = json!({"rows":lines,"image":image});
        }
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        workspace.stop_server(name);
    }

    // Intern complete rows and styles shared across states and breakpoints.
    fn record_row(
        &mut self,
        workspace: &fixture::Workspace,
        row: &[ratatui::buffer::Cell],
    ) -> usize {
        let mut runs = vec![];
        let mut x = 0;
        while x < row.len() {
            let cell = &row[x];
            let n = row[x..]
                .iter()
                .take_while(|c| c.style() == cell.style())
                .count();
            let text = workspace.normalize(row[x..x + n].iter().map(|c| c.symbol()).collect());

            let text = if cell.bg == Color::Rgb(22, 31, 46) || cell.bg == Color::Reset {
                text.trim_end()
            } else {
                &text
            };
            if !text.is_empty() {
                let style = index(
                    &mut self.styles,
                    json!([color(cell.fg), color(cell.bg), cell.modifier.bits()]),
                );
                runs.push(json!([x, style, text]));
            }
            x += n;
        }

        index(&mut self.rows, json!(runs))
    }
}

#[test]
#[ignore = "writes the interactive documentation examples"]
fn render_examples() {
    let mut book = Book::default();
    for width in [72, 38] {
        let w = fixture::Workspace::new();
        let mut record = |name, height, steps: &[(&str, &[KeyCode])]| {
            book.record(&w, name, width, height, steps)
        };
        record(
            "watcher",
            9,
            &[
                ("edit", &"**/*.rs".chars().map(Char).collect::<Vec<_>>()),
                ("watch", &[Enter]),
            ],
        );
        record(
            "runner",
            10,
            &[
                ("edit", &[Tab]),
                ("failed", &[Enter]),
                ("auto", &[Char('a')]),
                ("passed", &[Enter]),
                ("history", &[Char('h')]),
                ("success", &[Char('h'), Char('a')]),
            ],
        );
        record(
            "window-capture",
            15,
            &[
                ("capture", &[]),
                ("auto", &[Char('a')]),
                ("region", &[Char('r')]),
            ],
        );
        record(
            "prompt-builder",
            12,
            &[
                (
                    "review",
                    &"Fix this failing test. {{errors}}"
                        .chars()
                        .map(Char)
                        .collect::<Vec<_>>(),
                ),
                ("paste", &[Enter]),
                ("edit", &[Enter, Esc]),
                ("help", &[F(1)]),
                ("more", &[Down; 9]),
            ],
        );
        record(
            "notifications",
            17,
            &[
                ("list", &[]),
                ("settings", &[Char('s')]),
                ("muted", &[Right]),
                ("review", &[Esc, Enter]),
                ("accepted", &[Char('y')]),
            ],
        );
        record(
            "notifications",
            12,
            &[
                ("selected", &[Down, Down]),
                ("desktop", &[Enter]),
                ("second", &[Right]),
                ("dismissed", &[Char('d')]),
            ],
        );
        record(
            "diff",
            16,
            &[
                ("patch", &[]),
                ("tree", &[Char('c')]),
                ("second", &[Down]),
                ("next", &[Char('d')]),
            ],
        );
        record(
            "explorer",
            11,
            &[
                ("files", &[]),
                ("src", &[Enter]),
                ("next", &[Left, Down]),
                ("cargo", &[Enter]),
                ("readme", &[Esc, Down]),
                ("preview", &[Enter]),
                ("recent", &[Esc, Char('s')]),
            ],
        );
        record(
            "worktrees",
            9,
            &[("main", &[]), ("fix", &[Down]), ("review", &[Down])],
        );
        record("processes", 6, &[("tasks", &[]), ("ports", &[Char('p')])]);
        record("costs", 13, &[("pane", &[]), ("workspace", &[Tab])]);
        record(
            "snapshots",
            6,
            &[
                ("checks", &[]),
                ("copy-checks", &[Char('d')]),
                ("delete-checks", &[Esc, Delete]),
                ("docs", &[Esc, Down]),
                ("copy-docs", &[Char('d')]),
                ("delete-docs", &[Esc, Delete]),
                ("review", &[Esc, Down]),
                ("copy-review", &[Char('d')]),
                ("delete-review", &[Esc, Delete]),
            ],
        );
        record(
            "sessions",
            if width == 38 { 12 } else { 18 },
            &[
                ("list", &[]),
                ("rename", &[F(2)]),
                ("next", &[Esc, Down]),
                ("rename-next", &[F(2)]),
                ("saved", &[Esc, Down]),
                ("new", &[Char('n')]),
            ],
        );
        record(
            "clipboard",
            6,
            &[
                ("test", &[]),
                ("url", &[Down]),
                ("code", &[Down]),
                ("build", &[Down]),
                (
                    "search",
                    &"build cargo".chars().map(Char).collect::<Vec<_>>(),
                ),
                ("deleted", &[Delete]),
            ],
        );
        record(
            "remotes",
            if width == 38 { 14 } else { 22 },
            &[
                ("online", &[]),
                ("add", &[Char('n'), Char('l'), Char('a'), Char('b')]),
                ("tabs", &[Esc, Enter]),
                ("panes", &[Enter]),
                ("logs", &[Down]),
                ("linked", &[Enter]),
                (
                    "edit",
                    &[
                        Char('e'),
                        Char('O'),
                        Char('r'),
                        Char('b'),
                        Char('i'),
                        Char('t'),
                        Right,
                    ],
                ),
                ("named", &[Enter]),
            ],
        );
    }
    let mut out = Vec::new();
    writeln!(out, "{{\"styles\":{},", json!(book.styles)).unwrap();
    let rows = book
        .rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join(",\n");
    writeln!(out, "\"rows\":[\n{rows}\n],").unwrap();
    writeln!(out, "\"frames\":{}}}", book.frames).unwrap();
    assert!(!String::from_utf8_lossy(&out).contains("/tmp/"));
    fs::write("../../website/demo/component-frames.json", out).unwrap();
}
