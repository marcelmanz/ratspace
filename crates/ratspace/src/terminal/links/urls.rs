//! Index only logical lines touching the viewport. Rendering and hit testing
//! share the same cell ranges, even when a URL starts in scrollback.
use super::Terminal;
use fux_vt::{Mark, Screen};
use regex::Regex;
use std::{cell::Ref, sync::LazyLock};

type Pos = (usize, u16);

pub(in crate::terminal) fn web_urls(text: &str) -> impl Iterator<Item = (usize, &str)> {
    static URL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)\bhttps?://[^\s<>"'`\x00-\x1f]+"#).unwrap());
    URL.find_iter(text).filter_map(|m| {
        let mut uri = m.as_str().trim_end_matches(['.', ',', ';', ':', '!', '?']);
        // Strip enclosing punctuation without breaking paths or IPv6 hosts.
        if uri.ends_with([')', ']', '}']) {
            let mut extra = [('(', ')'), ('[', ']'), ('{', '}')].map(|(open, close)| {
                let count = uri
                    .matches(close)
                    .count()
                    .saturating_sub(uri.matches(open).count());
                (close, count)
            });
            uri = uri.trim_end_matches(|c| {
                if let Some((_, n)) = extra.iter_mut().find(|(close, n)| c == *close && *n > 0) {
                    *n -= 1;
                    true
                } else {
                    false
                }
            });
        }
        let (_, rest) = uri.split_once("://")?;
        (!rest.is_empty() && !rest.starts_with(['/', '?', '#'])).then_some((m.start(), uri))
    })
}

pub(in crate::terminal) struct Url {
    pub start: Pos,
    pub end: Pos,
    pub uri: Box<str>,
}

#[derive(Default)]
pub(in crate::terminal) struct Index {
    stamp: Option<(Mark, usize)>,
    urls: Vec<Url>,
    line: String,
}

impl Terminal {
    pub(in crate::terminal) fn urls(&self) -> Ref<'_, [Url]> {
        let screen = self.screen();
        let top = screen.history_len() - self.scroll_offset();
        let stamp = (screen.mark(), top);
        if self.urls.borrow().stamp != Some(stamp) {
            let mut index = self.urls.borrow_mut();
            index.refresh(screen, top);
            index.stamp = Some(stamp);
        }
        Ref::map(self.urls.borrow(), |index| index.urls.as_slice())
    }
}

impl Index {
    fn refresh(&mut self, screen: &Screen, top: usize) {
        let mut first = top;
        // Don't walk unbounded history for a single unbroken line.
        while first > top.saturating_sub(128) && screen.rows().nth(first - 1).unwrap().continues() {
            first -= 1;
        }
        let bottom = top + usize::from(screen.window().rows());
        let previous = self
            .stamp
            .filter(|&(mark, old)| old == top && !screen.full_refresh_since(mark));
        if previous.is_none() {
            self.urls.clear();
        }
        // Reuse links above a changing prompt. After invalidating a link,
        // rescan through the last cached URL, then skip unchanged rows again.
        let last_link = self.urls.last().map(|u| u.end.0);
        let mut dirty = false;
        for (y, row) in screen
            .rows()
            .enumerate()
            .skip(first)
            .take(bottom - first + 128)
        {
            dirty |= previous.is_none_or(|(mark, _)| row.changed_since(mark));
            if row.continues() {
                continue;
            }
            if dirty {
                if self.urls.last().is_some_and(|u| u.end.0 >= first) {
                    self.urls
                        .truncate(self.urls.partition_point(|u| u.end.0 < first));
                }
                self.scan(screen, first, y);
                dirty = last_link.is_some_and(|last| last > y);
            }
            if y + 1 >= bottom {
                break;
            }
            first = y + 1;
        }
    }

    fn scan(&mut self, screen: &Screen, first: usize, last: usize) {
        let glyphs = || {
            screen
                .rows()
                .enumerate()
                .skip(first)
                .take(last - first + 1)
                .flat_map(|(y, row)| {
                    let limit = if row.continues() {
                        row.len()
                    } else {
                        row.stored_len()
                    };
                    row.glyphs()
                        .take_while(move |&(x, _)| usize::from(x) < limit)
                        .map(move |(x, cell)| {
                            // An OSC 8 label must never become a second destination.
                            let symbol = if cell.attributes().hidden()
                                || (row.has_links() && row.link(x.into()).is_some())
                            {
                                " "
                            } else {
                                cell.shown()
                            };
                            ((y, x), cell.is_wide(), symbol)
                        })
                })
        };
        let text = &mut self.line;
        text.clear();
        for (_, _, symbol) in glyphs() {
            if text.len() + symbol.len() > 64 * 1024 {
                return;
            }
            text.push_str(symbol);
        }
        if !text.contains("://") {
            return;
        }
        // Map bytes to cells in one forward pass, and only on lines with a match.
        let mut cells = glyphs();
        let mut offset = 0;
        for (byte, uri) in web_urls(text) {
            let mut start = None;
            for (pos, wide, symbol) in cells.by_ref() {
                offset += symbol.len();
                if offset > byte {
                    start.get_or_insert(pos);
                }
                if offset >= byte + uri.len() {
                    self.urls.push(Url {
                        start: start.unwrap(),
                        end: (pos.0, pos.1 + u16::from(wide)),
                        uri: uri.into(),
                    });
                    break;
                }
            }
        }
    }
}
