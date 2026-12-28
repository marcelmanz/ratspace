//! Generate the SSH walkthrough using the same layout and renderer as attach.
use super::{Buffer, Rect, Surface, View, Workspace};
use ratatui::style::Color;
use serde_json::{Value, json};

#[test]
#[ignore = "writes the terminal walkthrough for the Remotes guide"]
fn render_ssh_walkthrough() {
    let mut frames = json!({});
    for width in [44, 76] {
        let bounds = Rect::new(0, 0, width, if width == 44 { 16 } else { 15 });
        let half = width / 2;
        let tile = |id, title, x, y| {
            json!({
                "id":id,"title":title,"graphical":false,"sources":[], "floating":false,"statuses":"",
                "area":{"x":x,"y":0,"width":half,"height":10},
                "space":{"x":if x==0{0}else{half+2},"y":y,"width":half-2,"height":9}
            })
        };
        let meta: Workspace = serde_json::from_value(json!({
            "host":"server","session":"work","generation":"demo",
            "tabs":[{"id":"tab-1","number":"1","layout":"split","panes":[1,2]}],
            "panes":[tile(1,"npm run dev",0,0),tile(2,"server logs",half,3)]
        }))
        .unwrap();
        let mut view = View {
            meta: Some(meta),
            active: 2,
            ..Default::default()
        };
        let mint = Color::Rgb(142, 213, 181);
        let blue = Color::Rgb(154, 200, 248);
        let text = Color::Reset;
        for (id, lines) in [
            (
                1,
                [
                    ("$ npm run dev", text),
                    ("", text),
                    ("  vite  ready", mint),
                    ("  :3000", blue),
                    ("", text),
                ],
            ),
            (
                2,
                [
                    ("$ tail -f log", text),
                    ("", text),
                    ("200 GET /", mint),
                    ("200 GET /api", mint),
                    ("▌", blue),
                ],
            ),
        ] {
            let mut grid = Buffer::empty(Rect::new(0, 0, half, 6));
            for (i, (line, color)) in lines.iter().enumerate() {
                grid.set_string(0, i as u16, line, *color);
            }
            view.frames.insert(
                id,
                Surface {
                    grid: Some(grid),
                    ..Default::default()
                },
            );
        }
        for space in [false, true] {
            view.space = space;
            view.arrange(bounds);
            let mut grid = Buffer::empty(bounds);
            view.draw(&mut grid);
            let mut rows = vec![];
            for row in grid.content.chunks_exact(usize::from(width)) {
                let mut runs = vec![];
                let mut x = 0;
                while x < row.len() {
                    let color = row[x].fg;
                    let len = row[x..].iter().take_while(|cell| cell.fg == color).count();
                    let text: String = row[x..x + len].iter().map(|cell| cell.symbol()).collect();
                    if !text.trim().is_empty() {
                        let fg = match color {
                            Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
                            _ => String::new(),
                        };
                        runs.push(json!([x, fg, text.trim_end()]));
                    }
                    x += len;
                }
                rows.push(Value::Array(runs));
            }
            frames[width.to_string()][if space { "space" } else { "tiles" }] = json!(rows);
        }
    }
    std::fs::write(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../website/demo/remote-tui.json"
        ),
        format!("{frames}\n"),
    )
    .unwrap();
}
