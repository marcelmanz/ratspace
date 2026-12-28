//! Human-readable views of workspace API results. Keep full records under --json.
use super::table::Listing;
use anyhow::Result;
use serde_json::Value;

fn text(value: &Value) -> &str {
    value.as_str().filter(|s| !s.is_empty()).unwrap_or("-")
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn marked_id(row: &Value) -> String {
    let mark = if row["focused"] == true { "*" } else { " " };
    format!("{mark} {}", text(&row["id"]))
}

pub(super) fn print(method: &str, result: &Value) -> Result<()> {
    match method {
        "api.list" | "component.list" => {
            let (field, heading) = if method == "api.list" {
                ("method", "Method")
            } else {
                ("name", "Component")
            };
            let mut list = Listing::new([heading, "Description"]);
            for row in items(result) {
                list.row([text(&row[field]), text(&row["description"])]);
            }
            list.print("No entries.")
        }
        "tab.list" => tabs(result),
        "pane.list" => panes(result),
        "app.list" => apps(result),
        "timeline.list" => timeline(result),
        "workspace.imports" => imports(result),
        "workspace.browse" => browse(result),
        "component.ports" => ports(result),
        "component.inputs" => inputs(result),
        "cost.list" => costs(result),
        _ => {
            use std::io::Write;
            writeln!(std::io::stdout().lock(), "{result:#}")?;
            Ok(())
        }
    }
}

fn tabs(result: &Value) -> Result<()> {
    let mut list = Listing::new(["Tab", "Number", "Layout", "Panes"]);
    for row in items(result) {
        let panes = items(&row["panes"])
            .iter()
            .map(text)
            .collect::<Vec<_>>()
            .join(", ");
        list.row([
            &marked_id(row),
            text(&row["number"]),
            text(&row["layout"]),
            &panes,
        ]);
    }
    list.print("No tabs.")
}

fn panes(result: &Value) -> Result<()> {
    let mut list = Listing::new(["Pane", "Tab", "Remote", "Title"]);
    if !items(result).iter().any(|r| r["remote"].is_object()) {
        list.hide(2);
    }
    for row in items(result) {
        list.row([
            &marked_id(row),
            text(&row["tab"]),
            text(&row["remote"]["target"]),
            text(&row["title"]),
        ]);
    }
    list.print("No panes.")
}

fn apps(result: &Value) -> Result<()> {
    let mut list = Listing::new(["Window", "Pane", "App ID", "Title"]);
    list.hide_below(3, 46);
    for row in items(result) {
        list.row([
            &marked_id(row),
            text(&row["pane"]),
            text(&row["app_id"]),
            text(&row["title"]),
        ]);
    }
    list.print("No graphical apps.")
}

fn timeline(result: &Value) -> Result<()> {
    let mut list = Listing::new(["Time (UTC)", "Pane", "Event", "Detail"]);
    for row in items(result) {
        let t = row["time"].as_u64().unwrap_or_default();
        let time = format!("{:02}:{:02}:{:02}", t / 3600 % 24, t / 60 % 60, t % 60);
        list.row([
            &time,
            text(&row["pane"]),
            text(&row["label"]),
            text(&row["detail"]),
        ]);
    }
    list.print("No events.")
}

fn imports(result: &Value) -> Result<()> {
    let mut list = Listing::new(["Workspace", "Status", "Via", "Panes", "Clipboard"]);
    list.hide_below(4, 52);
    for row in items(result) {
        let count = row["panes"].as_object().map_or(0, |p| p.len());
        list.row([
            text(&row["target"]),
            if row["connected"] == true {
                "Online"
            } else {
                "Offline"
            },
            match text(&row["transport"]) {
                "p2p" => "P2P",
                "ssh" => "SSH",
                "local" => "Local",
                other => other,
            },
            &count.to_string(),
            if row["clipboard"] == true {
                "On"
            } else {
                "Off"
            },
        ]);
    }
    list.print("No imported workspaces.")
}

fn browse(result: &Value) -> Result<()> {
    let mut list = Listing::new(["Tab", "Pane", "Kind", "Title"]);
    for tab in items(&result["tabs"]) {
        let number = text(&tab["number"]);
        let panes = items(&tab["panes"]);
        if panes.is_empty() {
            list.row([number, "-", "-", "-"]);
        }
        for pane in panes {
            list.row([
                number,
                text(&pane["id"]),
                text(&pane["kind"]),
                text(&pane["title"]),
            ]);
        }
    }
    list.print("No remote tabs.")
}

fn ports(result: &Value) -> Result<()> {
    let mut list = Listing::new(["Port", "Direction", "Kind", "Type"]);
    for (field, direction) in [("inputs", "In"), ("outputs", "Out")] {
        for port in items(&result[field]) {
            list.row([
                text(&port["name"]),
                direction,
                text(&port["kind"]),
                text(&port["type"]),
            ]);
        }
    }
    list.print("No declared ports.")
}

fn inputs(result: &Value) -> Result<()> {
    let mut list = Listing::new(["Source", "Title", "Directory", "State keys"]);
    list.hide_below(2, 58);
    for row in items(result) {
        let keys = row["state"]
            .as_object()
            .into_iter()
            .flat_map(|state| state.keys())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        list.row([
            text(&row["id"]),
            text(&row["title"]),
            text(&row["cwd"]),
            &keys,
        ]);
    }
    list.print("No connected inputs.")
}

fn costs(result: &Value) -> Result<()> {
    let mut list = Listing::new(["Pane", "Session", "Model", "Input", "Output", "USD"]);
    list.hide_below(2, 68);
    list.hide_below(3, 56);
    list.hide_below(4, 56);
    for row in items(&result["sessions"]) {
        list.row([
            text(&row["pane"]),
            text(&row["session"]),
            text(&row["model"]),
            &row["input_tokens"].to_string(),
            &row["output_tokens"].to_string(),
            &usd(&row["usd_micros"]),
        ]);
    }
    if items(&result["sessions"]).len() > 1 {
        list.row(["Total", "", "", "", "", &usd(&result["usd_micros"])]);
    }
    list.print("No reported costs.")
}

fn usd(value: &Value) -> String {
    let micros = value.as_u64().unwrap_or_default();
    let fraction = format!("{:06}", micros % 1_000_000);
    let digits = fraction.trim_end_matches('0').len().max(2);
    format!("{}.{}", micros / 1_000_000, &fraction[..digits])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn costs_keep_sub_cent_precision() {
        assert_eq!(usd(&json!(0)), "0.00");
        assert_eq!(usd(&json!(1)), "0.000001");
        assert_eq!(usd(&json!(1_250_000)), "1.25");
        assert_eq!(usd(&json!(1_900_100)), "1.9001");
    }
}
