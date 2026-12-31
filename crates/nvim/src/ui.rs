//! Receives Neovim's redraw notifications, keeps the grid model up to date and
//! hands every flushed [`Frame`] to a sink.

use crate::grid::{Frame, Grid};
use crate::redraw::parse_redraw;
use crate::session::Writer;
use nvim_rs::{Handler, Neovim, Value};
use std::sync::{Arc, Mutex, PoisonError};

/// Receives frames; called from Neovim's I/O task, so it must not block.
pub type FrameSink = Arc<dyn Fn(Frame) + Send + Sync>;

/// Receives events from the `querymoon` plugin; must not block.
pub type EventSink = Arc<dyn Fn(PluginEvent) + Send + Sync>;

/// An event sent by the `querymoon` Lua plugin (`rpcnotify(chan, "querymoon", {...})`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginEvent {
    OpenLog,
    OpenSettings,
    /// The preview closed without a language server to answer through.
    EditPreviewClosed {
        id: u64,
    },
    /// The current buffer changed.
    BufEnter {
        /// File path; `None` for unnamed buffers.
        path: Option<std::path::PathBuf>,
        /// `buftype` (empty for normal file buffers).
        buftype: String,
        filetype: String,
    },
    /// The colorscheme (or `'background'`) changed: resolved highlight groups as
    /// (name, fg, bg) in 24-bit RGB.
    Theme {
        /// `'background'`: `dark` or `light`.
        background: String,
        groups: Vec<(String, Option<u32>, Option<u32>)>,
    },
}

impl PluginEvent {
    /// Parses the arguments of a `querymoon` notification; unknown events give `None`.
    #[must_use]
    pub fn parse(args: &[Value]) -> Option<Self> {
        let map = args.first()?.as_map()?;
        let field = |key: &str| {
            map.iter()
                .find(|(k, _)| k.as_str() == Some(key))
                .map(|(_, v)| v)
        };
        let get = |key: &str| field(key).and_then(Value::as_str).map(str::to_owned);
        match get("event")?.as_str() {
            "open_log" => Some(Self::OpenLog),
            "open_settings" => Some(Self::OpenSettings),
            "edit_preview_closed" => Some(Self::EditPreviewClosed {
                id: field("id")?.as_u64()?,
            }),
            "buf_enter" => Some(Self::BufEnter {
                path: get("path")
                    .filter(|p| !p.is_empty())
                    .map(std::path::PathBuf::from),
                buftype: get("buftype").unwrap_or_default(),
                filetype: get("filetype").unwrap_or_default(),
            }),
            "theme" => {
                let color = |v: Option<&Value>| {
                    v.and_then(Value::as_i64)
                        .and_then(|c| u32::try_from(c).ok())
                };
                let groups =
                    field("groups")
                        .and_then(Value::as_array)
                        .map_or_else(Vec::new, |groups| {
                            groups
                                .iter()
                                .filter_map(|g| {
                                    let g = g.as_array()?;
                                    Some((
                                        g.first()?.as_str()?.to_owned(),
                                        color(g.get(1)),
                                        color(g.get(2)),
                                    ))
                                })
                                .collect()
                        });
                Some(Self::Theme {
                    background: get("background").unwrap_or_default(),
                    groups,
                })
            }
            _ => None,
        }
    }
}

/// [`Handler`] that maintains the main grid.
#[derive(Clone)]
pub struct RedrawHandler {
    grid: Arc<Mutex<Grid>>,
    sink: FrameSink,
    events: Option<EventSink>,
}

impl RedrawHandler {
    #[must_use]
    pub fn new(sink: FrameSink) -> Self {
        Self {
            grid: Arc::new(Mutex::new(Grid::new())),
            sink,
            events: None,
        }
    }

    /// Also delivers `querymoon` plugin events to `events`.
    #[must_use]
    pub fn with_events(mut self, events: EventSink) -> Self {
        self.events = Some(events);
        self
    }

    /// Shared access to the grid (e.g. for snapshots).
    #[must_use]
    pub fn grid(&self) -> Arc<Mutex<Grid>> {
        Arc::clone(&self.grid)
    }

    /// Applies the arguments of one `redraw` notification.
    pub fn handle_redraw(&self, batches: &[Value]) {
        let (events, malformed) = parse_redraw(batches);
        if malformed > 0 {
            tracing::warn!(malformed, "skipped malformed redraw events");
        }
        let frames: Vec<Frame> = {
            let mut grid = self.grid.lock().unwrap_or_else(PoisonError::into_inner);
            events.iter().filter_map(|e| grid.apply(e)).collect()
        };
        for frame in frames {
            (self.sink)(frame);
        }
    }
}

impl Handler for RedrawHandler {
    type Writer = Writer;

    fn handle_notify(
        &self,
        name: String,
        args: Vec<Value>,
        _neovim: Neovim<Writer>,
    ) -> impl Future<Output = ()> + Send {
        // Handled synchronously: notifications must be applied in order anyway.
        match name.as_str() {
            "redraw" => self.handle_redraw(&args),
            "querymoon" => {
                if let (Some(events), Some(event)) = (&self.events, PluginEvent::parse(&args)) {
                    events(event);
                }
            }
            _ => {}
        }
        std::future::ready(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arr(items: Vec<Value>) -> Value {
        Value::Array(items)
    }

    #[test]
    #[allow(clippy::unreadable_literal)] // Colors read as #rrggbb.
    fn parses_theme_events() {
        let event = Value::Map(vec![
            ("event".into(), "theme".into()),
            ("background".into(), "light".into()),
            (
                "groups".into(),
                arr(vec![
                    arr(vec!["Normal".into(), 0x112233.into(), 0xffffff.into()]),
                    arr(vec!["Title".into(), 0xc4a7e7.into(), (-1).into()]),
                    arr(vec![1.into()]),
                ]),
            ),
        ]);
        assert_eq!(
            PluginEvent::parse(&[event]),
            Some(PluginEvent::Theme {
                background: "light".into(),
                groups: vec![
                    ("Normal".into(), Some(0x112233), Some(0xffffff)),
                    ("Title".into(), Some(0xc4a7e7), None),
                ],
            })
        );
        let empty = Value::Map(vec![("event".into(), "theme".into())]);
        assert_eq!(
            PluginEvent::parse(&[empty]),
            Some(PluginEvent::Theme {
                background: String::new(),
                groups: Vec::new()
            })
        );
    }

    #[test]
    fn flush_sends_frames_to_sink() {
        let frames = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&frames);
        let handler = RedrawHandler::new(Arc::new(move |f| seen.lock().unwrap().push(f)));
        handler.handle_redraw(&[
            arr(vec![
                "grid_resize".into(),
                arr(vec![1.into(), 3.into(), 1.into()]),
            ]),
            arr(vec![
                "grid_line".into(),
                arr(vec![
                    1.into(),
                    0.into(),
                    0.into(),
                    arr(vec![arr(vec!["h".into()]), arr(vec!["i".into()])]),
                ]),
            ]),
            arr(vec!["flush".into(), arr(vec![])]),
            Value::from("garbage"),
        ]);
        let frames = frames.lock().unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].rows[0].runs[0].cells, ["h", "i", " "]);
        assert_eq!(handler.grid().lock().unwrap().row_text(0), "hi ");
    }

    #[test]
    fn no_flush_no_frame() {
        let count = Arc::new(Mutex::new(0));
        let seen = Arc::clone(&count);
        let handler = RedrawHandler::new(Arc::new(move |_| *seen.lock().unwrap() += 1));
        handler.handle_redraw(&[arr(vec!["grid_clear".into(), arr(vec![1.into()])])]);
        assert_eq!(*count.lock().unwrap(), 0);
    }

    fn map(pairs: Vec<(&str, &str)>) -> Value {
        Value::Map(
            pairs
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }

    #[test]
    fn parses_plugin_events() {
        assert_eq!(
            PluginEvent::parse(&[map(vec![
                ("event", "buf_enter"),
                ("path", "/w/q.sql"),
                ("buftype", ""),
                ("filetype", "sql"),
            ])]),
            Some(PluginEvent::BufEnter {
                path: Some("/w/q.sql".into()),
                buftype: String::new(),
                filetype: "sql".into(),
            })
        );
        assert_eq!(
            PluginEvent::parse(&[map(vec![("event", "buf_enter"), ("path", "")])]),
            Some(PluginEvent::BufEnter {
                path: None,
                buftype: String::new(),
                filetype: String::new(),
            })
        );
        assert_eq!(PluginEvent::parse(&[map(vec![("event", "other")])]), None);
        assert_eq!(PluginEvent::parse(&[Value::from(1)]), None);
        assert_eq!(PluginEvent::parse(&[]), None);
    }
}
