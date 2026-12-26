use crate::input::{ChildFrame, ControlMark, ElementTarget, RenderedPart, RenderedText};
use crate::python::{is_alnum, is_space};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameBoundary {
    pub opening: String,
    pub closing: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameMarkers {
    next: u64,
}

impl Default for FrameMarkers {
    fn default() -> Self {
        Self { next: 1 }
    }
}

impl FrameMarkers {
    pub fn attached(&mut self) -> FrameBoundary {
        let number = self.take();
        FrameBoundary {
            opening: format!("[frame {number}]"),
            closing: format!("[/frame {number}]"),
        }
    }

    pub fn unavailable(&mut self) -> String {
        format!("[frame {} unavailable]", self.take())
    }

    fn take(&mut self) -> u64 {
        let number = self.next;
        self.next += 1;
        number
    }
}

pub fn normalize_rendered_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\0', "")
}

pub fn rendered_controls(document: &RenderedText) -> Vec<&ElementTarget> {
    let mut controls = Vec::new();
    let mut stack = vec![document.parts.iter()];
    while let Some(parts) = stack.last_mut() {
        match parts.next() {
            None => {
                stack.pop();
            }
            Some(RenderedPart::Control(control)) => controls.push(&control.target),
            Some(RenderedPart::Frame(ChildFrame {
                document: Some(child),
            })) => stack.push(child.parts.iter()),
            Some(RenderedPart::Text(_) | RenderedPart::Frame(ChildFrame { document: None })) => {}
        }
    }
    controls
}

fn frame_documents(document: &RenderedText) -> impl Iterator<Item = &RenderedText> {
    document.parts.iter().filter_map(|part| match part {
        RenderedPart::Frame(ChildFrame { document }) => document.as_ref(),
        RenderedPart::Text(_) | RenderedPart::Control(_) => None,
    })
}

pub fn frames_show_text(document: &RenderedText) -> bool {
    let mut frames: Vec<&RenderedText> = frame_documents(document).collect();
    while let Some(frame) = frames.pop() {
        let shows = frame.parts.iter().any(|part| match part {
            RenderedPart::Text(chunk) => !chunk.text.trim().is_empty(),
            RenderedPart::Control(_) => true,
            RenderedPart::Frame(_) => false,
        });
        if shows {
            return true;
        }
        frames.extend(frame_documents(frame));
    }
    false
}

pub fn render_page_text(
    document: &RenderedText,
    mut mark: impl FnMut(&ControlMark, &str, &str) -> Option<String>,
) -> String {
    let mut writer = Writer::default();
    let mut frames = FrameMarkers::default();
    let mut stack: Vec<(&[RenderedPart], usize, Option<String>)> = vec![(&document.parts, 0, None)];
    while let Some((parts, index, closing)) = stack.pop() {
        let Some(part) = parts.get(index) else {
            if let Some(closing) = closing {
                writer.marker(&closing);
            }
            continue;
        };
        stack.push((parts, index + 1, closing));
        match part {
            RenderedPart::Text(chunk) => writer.text(&chunk.text),
            RenderedPart::Control(control) => {
                if let Some(marker) = mark(control, &writer.before, &text_after(parts, index)) {
                    writer.control(&marker);
                }
            }
            RenderedPart::Frame(ChildFrame { document: None }) => {
                writer.marker(&frames.unavailable());
            }
            RenderedPart::Frame(ChildFrame {
                document: Some(child),
            }) => {
                let boundary = frames.attached();
                writer.marker(&boundary.opening);
                stack.push((&child.parts, 0, Some(boundary.closing)));
            }
        }
    }
    writer.rendered
}

fn text_after(parts: &[RenderedPart], index: usize) -> String {
    parts
        .iter()
        .skip(index + 1)
        .map_while(|part| match part {
            RenderedPart::Text(chunk) => Some(chunk.text.as_str()),
            RenderedPart::Control(_) | RenderedPart::Frame(_) => None,
        })
        .collect()
}

struct Writer {
    rendered: String,
    before: String,
    at_line_start: bool,
    after_space: bool,
    after_marker: bool,
}

impl Default for Writer {
    fn default() -> Self {
        Self {
            rendered: String::new(),
            before: String::new(),
            at_line_start: true,
            after_space: true,
            after_marker: false,
        }
    }
}

impl Writer {
    fn text(&mut self, text: &str) {
        let separated = self.after_marker && text.chars().next().is_some_and(is_alnum);
        self.after_marker = false;
        for piece in [if separated { " " } else { "" }, text] {
            self.rendered.push_str(piece);
            self.before.push_str(piece);
        }
        let normalized = normalize_rendered_text(text);
        if let Some(last) = normalized.chars().next_back() {
            self.at_line_start = last == '\n';
            self.after_space = is_space(last);
        }
    }

    fn control(&mut self, marker: &str) {
        if self.after_space {
            self.text(marker);
        } else {
            self.text(&format!(" {marker}"));
        }
        self.before.clear();
        self.after_marker = true;
    }

    fn marker(&mut self, marker: &str) {
        if !self.at_line_start {
            self.text("\n");
        }
        self.text(marker);
        self.text("\n");
        self.before.clear();
    }
}
