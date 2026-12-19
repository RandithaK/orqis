use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    div, prelude::FluentBuilder as _, px, Animation, AnimationExt as _, AnyElement, App, ElementId,
    FontStyle, FontWeight, HighlightStyle, InteractiveElement as _, InteractiveText, IntoElement,
    ParentElement, RenderOnce, SharedString, StrikethroughStyle, Styled, StyledText,
    UnderlineStyle, Window,
};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::icons::{icon, OrqisIcon};
use crate::primitives::ScrollableElement as _;
use crate::theme::{OrqisTheme, FONT_MONO};

/// A styled inline span parsed from GFM Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub link: Option<String>,
}

/// A list item parsed from GFM Markdown, optionally carrying a tasklist checkbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    pub checked: Option<bool>,
    pub blocks: Vec<MarkdownBlock>,
}

/// A block-level element parsed from GFM Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownBlock {
    Paragraph(Vec<InlineSpan>),
    Heading {
        level: u8,
        spans: Vec<InlineSpan>,
    },
    CodeBlock {
        lang: Option<String>,
        code: String,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    Blockquote(Vec<MarkdownBlock>),
    Table {
        alignments: Vec<TableAlign>,
        headers: Vec<Vec<InlineSpan>>,
        rows: Vec<Vec<Vec<InlineSpan>>>,
    },
    Rule,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAlign {
    None,
    Left,
    Center,
    Right,
}

impl From<Alignment> for TableAlign {
    fn from(value: Alignment) -> Self {
        match value {
            Alignment::None => Self::None,
            Alignment::Left => Self::Left,
            Alignment::Center => Self::Center,
            Alignment::Right => Self::Right,
        }
    }
}

#[derive(Default)]
struct InlineStyleState {
    bold: usize,
    italic: usize,
    strikethrough: usize,
    link_stack: Vec<String>,
}

impl InlineStyleState {
    fn push_text(&self, out: &mut Vec<InlineSpan>, text: &str, code: bool) {
        if text.is_empty() {
            return;
        }
        out.push(InlineSpan {
            text: text.to_string(),
            bold: self.bold > 0,
            italic: self.italic > 0,
            strikethrough: self.strikethrough > 0,
            code,
            link: self.link_stack.last().cloned(),
        });
    }
}

enum OpenBlock {
    Paragraph(Vec<InlineSpan>),
    Heading {
        level: u8,
        spans: Vec<InlineSpan>,
    },
    CodeBlock {
        lang: Option<String>,
        code: String,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    ListItem {
        checked: Option<bool>,
        blocks: Vec<MarkdownBlock>,
    },
    Blockquote(Vec<MarkdownBlock>),
    Table {
        alignments: Vec<TableAlign>,
        headers: Vec<Vec<InlineSpan>>,
        rows: Vec<Vec<Vec<InlineSpan>>>,
        in_head: bool,
        current_row: Vec<Vec<InlineSpan>>,
        current_cell: Option<Vec<InlineSpan>>,
    },
}

/// Parse GFM Markdown (`tables`, `strikethrough`, `tasklists`, fenced code blocks)
/// into structured [`MarkdownBlock`]s.
pub fn parse_markdown(input: &str) -> Vec<MarkdownBlock> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(input, options);

    let mut root: Vec<MarkdownBlock> = Vec::new();
    let mut stack: Vec<OpenBlock> = Vec::new();
    let mut inline = InlineStyleState::default();

    let push_block =
        |stack: &mut Vec<OpenBlock>, root: &mut Vec<MarkdownBlock>, block: MarkdownBlock| {
            if let Some(parent) = stack.last_mut() {
                match parent {
                    OpenBlock::ListItem { blocks, .. } | OpenBlock::Blockquote(blocks) => {
                        blocks.push(block);
                    }
                    _ => root.push(block),
                }
            } else {
                root.push(block);
            }
        };

    let push_spans_to_top =
        |stack: &mut Vec<OpenBlock>, text: &str, code: bool, inline: &InlineStyleState| {
            if let Some(top) = stack.last_mut() {
                match top {
                    OpenBlock::Paragraph(spans) | OpenBlock::Heading { spans, .. } => {
                        inline.push_text(spans, text, code);
                    }
                    OpenBlock::CodeBlock { code: buf, .. } => {
                        buf.push_str(text);
                    }
                    OpenBlock::ListItem { blocks, .. } => {
                        if let Some(MarkdownBlock::Paragraph(spans)) = blocks.last_mut() {
                            inline.push_text(spans, text, code);
                        } else {
                            let mut spans = Vec::new();
                            inline.push_text(&mut spans, text, code);
                            if !spans.is_empty() {
                                blocks.push(MarkdownBlock::Paragraph(spans));
                            }
                        }
                    }
                    OpenBlock::Table {
                        current_cell: Some(spans),
                        ..
                    } => {
                        inline.push_text(spans, text, code);
                    }
                    _ => {}
                }
            }
        };

    for event in parser {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => stack.push(OpenBlock::Paragraph(Vec::new())),
                Tag::Heading { level, .. } => {
                    let lvl = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    stack.push(OpenBlock::Heading {
                        level: lvl,
                        spans: Vec::new(),
                    });
                }
                Tag::CodeBlock(kind) => {
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => {
                            let first = info.split_whitespace().next().unwrap_or("").trim();
                            if first.is_empty() {
                                None
                            } else {
                                Some(first.to_string())
                            }
                        }
                        CodeBlockKind::Indented => None,
                    };
                    stack.push(OpenBlock::CodeBlock {
                        lang,
                        code: String::new(),
                    });
                }
                Tag::List(start) => {
                    stack.push(OpenBlock::List {
                        ordered: start.is_some(),
                        start: start.unwrap_or(1),
                        items: Vec::new(),
                    });
                }
                Tag::Item => {
                    stack.push(OpenBlock::ListItem {
                        checked: None,
                        blocks: Vec::new(),
                    });
                }
                Tag::BlockQuote(_) => {
                    stack.push(OpenBlock::Blockquote(Vec::new()));
                }
                Tag::Table(alignments) => {
                    stack.push(OpenBlock::Table {
                        alignments: alignments.into_iter().map(TableAlign::from).collect(),
                        headers: Vec::new(),
                        rows: Vec::new(),
                        in_head: false,
                        current_row: Vec::new(),
                        current_cell: None,
                    });
                }
                Tag::TableHead => {
                    if let Some(OpenBlock::Table {
                        in_head,
                        current_row,
                        ..
                    }) = stack.last_mut()
                    {
                        *in_head = true;
                        current_row.clear();
                    }
                }
                Tag::TableRow => {
                    if let Some(OpenBlock::Table { current_row, .. }) = stack.last_mut() {
                        current_row.clear();
                    }
                }
                Tag::TableCell => {
                    if let Some(OpenBlock::Table { current_cell, .. }) = stack.last_mut() {
                        *current_cell = Some(Vec::new());
                    }
                }
                Tag::Strong => inline.bold += 1,
                Tag::Emphasis => inline.italic += 1,
                Tag::Strikethrough => inline.strikethrough += 1,
                Tag::Link { dest_url, .. } => inline.link_stack.push(dest_url.to_string()),
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Paragraph => {
                    if let Some(OpenBlock::Paragraph(spans)) = stack.pop() {
                        push_block(&mut stack, &mut root, MarkdownBlock::Paragraph(spans));
                    }
                }
                TagEnd::Heading(_) => {
                    if let Some(OpenBlock::Heading { level, spans }) = stack.pop() {
                        push_block(
                            &mut stack,
                            &mut root,
                            MarkdownBlock::Heading { level, spans },
                        );
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some(OpenBlock::CodeBlock { lang, mut code }) = stack.pop() {
                        if code.ends_with('\n') {
                            code.pop();
                        }
                        push_block(
                            &mut stack,
                            &mut root,
                            MarkdownBlock::CodeBlock { lang, code },
                        );
                    }
                }
                TagEnd::List(_) => {
                    if let Some(OpenBlock::List {
                        ordered,
                        start,
                        items,
                    }) = stack.pop()
                    {
                        push_block(
                            &mut stack,
                            &mut root,
                            MarkdownBlock::List {
                                ordered,
                                start,
                                items,
                            },
                        );
                    }
                }
                TagEnd::Item => {
                    if let Some(OpenBlock::ListItem { checked, blocks }) = stack.pop() {
                        if let Some(OpenBlock::List { items, .. }) = stack.last_mut() {
                            items.push(ListItem { checked, blocks });
                        }
                    }
                }
                TagEnd::BlockQuote(_) => {
                    if let Some(OpenBlock::Blockquote(blocks)) = stack.pop() {
                        push_block(&mut stack, &mut root, MarkdownBlock::Blockquote(blocks));
                    }
                }
                TagEnd::TableCell => {
                    if let Some(OpenBlock::Table {
                        current_row,
                        current_cell,
                        ..
                    }) = stack.last_mut()
                    {
                        if let Some(cell) = current_cell.take() {
                            current_row.push(cell);
                        }
                    }
                }
                TagEnd::TableHead => {
                    if let Some(OpenBlock::Table {
                        in_head,
                        headers,
                        current_row,
                        ..
                    }) = stack.last_mut()
                    {
                        *headers = std::mem::take(current_row);
                        *in_head = false;
                    }
                }
                TagEnd::TableRow => {
                    if let Some(OpenBlock::Table {
                        in_head,
                        rows,
                        current_row,
                        ..
                    }) = stack.last_mut()
                    {
                        if !*in_head {
                            rows.push(std::mem::take(current_row));
                        }
                    }
                }
                TagEnd::Table => {
                    if let Some(OpenBlock::Table {
                        alignments,
                        headers,
                        rows,
                        ..
                    }) = stack.pop()
                    {
                        push_block(
                            &mut stack,
                            &mut root,
                            MarkdownBlock::Table {
                                alignments,
                                headers,
                                rows,
                            },
                        );
                    }
                }
                TagEnd::Strong => inline.bold = inline.bold.saturating_sub(1),
                TagEnd::Emphasis => inline.italic = inline.italic.saturating_sub(1),
                TagEnd::Strikethrough => {
                    inline.strikethrough = inline.strikethrough.saturating_sub(1)
                }
                TagEnd::Link => {
                    inline.link_stack.pop();
                }
                _ => {}
            },
            Event::Text(text) => push_spans_to_top(&mut stack, &text, false, &inline),
            Event::Code(text) => push_spans_to_top(&mut stack, &text, true, &inline),
            Event::SoftBreak => push_spans_to_top(&mut stack, " ", false, &inline),
            Event::HardBreak => push_spans_to_top(&mut stack, "\n", false, &inline),
            Event::Rule => push_block(&mut stack, &mut root, MarkdownBlock::Rule),
            Event::TaskListMarker(checked) => {
                if let Some(OpenBlock::ListItem { checked: slot, .. }) = stack.last_mut() {
                    *slot = Some(checked);
                }
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                push_spans_to_top(&mut stack, &html, false, &inline);
            }
            _ => {}
        }
    }

    root
}

pub type LinkHandler = Rc<dyn Fn(String, &mut Window, &mut App) + 'static>;

/// GFM Markdown renderer matching Orqis `.prose-chat` styling with optional
/// animated streaming caret (`7x14px`, `theme.brand`, 1s pulse).
#[derive(IntoElement)]
pub struct MarkdownView {
    id: ElementId,
    content: SharedString,
    streaming: bool,
    on_open_link: Option<LinkHandler>,
}

impl MarkdownView {
    pub fn new(id: impl Into<ElementId>, content: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            content: content.into(),
            streaming: false,
            on_open_link: None,
        }
    }

    pub fn streaming(mut self, streaming: bool) -> Self {
        self.streaming = streaming;
        self
    }

    pub fn on_open_link(
        mut self,
        handler: impl Fn(String, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open_link = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for MarkdownView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let blocks = parse_markdown(&self.content);
        let len = blocks.len();

        let mut container = div()
            .id(self.id.clone())
            .flex()
            .flex_col()
            .gap(px(9.0))
            .text_size(px(14.0))
            .line_height(px(22.0))
            .text_color(theme.text);

        if blocks.is_empty() && self.streaming {
            container = container.child(streaming_caret(&self.id, &theme));
            return container;
        }

        for (ix, block) in blocks.into_iter().enumerate() {
            let is_last = ix + 1 == len;
            let caret = if self.streaming && is_last {
                Some(streaming_caret(&self.id, &theme))
            } else {
                None
            };
            let el_id = ElementId::NamedChild(Arc::new(self.id.clone()), ix.to_string().into());
            let mut rendered = render_block(el_id, block, &theme, &self.on_open_link);
            if let Some(caret) = caret {
                rendered = div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap(px(4.0))
                    .child(div().min_w_0().flex_1().child(rendered))
                    .child(caret)
                    .into_any_element();
            }
            container = container.child(rendered);
        }

        container
    }
}

fn streaming_caret(parent_id: &ElementId, theme: &OrqisTheme) -> AnyElement {
    let caret_id = ElementId::NamedChild(Arc::new(parent_id.clone()), "caret".into());
    let brand = theme.brand;
    div()
        .w(px(7.0))
        .h(px(14.0))
        .mb(px(3.0))
        .rounded(px(1.5))
        .bg(brand)
        .with_animation(
            caret_id,
            Animation::new(Duration::from_secs(1))
                .repeat()
                .with_easing(gpui::pulsating_between(0.25, 1.0)),
            move |el, alpha| el.bg(brand.opacity(alpha)),
        )
        .into_any_element()
}

fn render_block(
    id: ElementId,
    block: MarkdownBlock,
    theme: &OrqisTheme,
    on_open_link: &Option<LinkHandler>,
) -> AnyElement {
    match block {
        MarkdownBlock::Paragraph(spans) => {
            render_spans(id, &spans, theme, on_open_link).into_any_element()
        }
        MarkdownBlock::Heading { level, spans } => {
            let size = match level {
                1 => px(18.0),
                2 => px(16.0),
                _ => px(14.0),
            };
            div()
                .text_size(size)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(render_spans(id, &spans, theme, on_open_link))
                .into_any_element()
        }
        MarkdownBlock::CodeBlock { lang, code } => div()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.code_bg)
            .when_some(lang, |el, lang| {
                el.child(
                    div()
                        .border_b_1()
                        .border_color(gpui::white().opacity(0.08))
                        .px_3()
                        .py(px(4.0))
                        .font_family(FONT_MONO)
                        .text_size(px(11.0))
                        .text_color(theme.code_text.opacity(0.7))
                        .child(lang),
                )
            })
            .child(
                div()
                    .w_full()
                    .overflow_x_scrollbar()
                    .p_3()
                    .font_family(FONT_MONO)
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(theme.code_text)
                    .child(code),
            )
            .into_any_element(),
        MarkdownBlock::List {
            ordered,
            start,
            items,
        } => {
            let mut list = div().flex().flex_col().gap(px(4.0)).pl_2();
            for (ix, item) in items.into_iter().enumerate() {
                let marker: AnyElement = match item.checked {
                    Some(true) => div()
                        .mt(px(3.0))
                        .flex()
                        .size(px(15.0))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .bg(theme.brand)
                        .child(icon(OrqisIcon::Check, px(11.0), theme.on_brand))
                        .into_any_element(),
                    Some(false) => div()
                        .mt(px(3.0))
                        .size(px(15.0))
                        .flex_shrink_0()
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.surface)
                        .into_any_element(),
                    None => {
                        let label = if ordered {
                            format!("{}.", start + ix as u64)
                        } else {
                            "•".to_string()
                        };
                        div()
                            .w(px(18.0))
                            .flex_shrink_0()
                            .text_color(theme.muted)
                            .child(label)
                            .into_any_element()
                    }
                };
                let mut body = div().min_w_0().flex_1().flex().flex_col().gap(px(4.0));
                for (bix, inner) in item.blocks.into_iter().enumerate() {
                    let bid = ElementId::NamedChild(
                        Arc::new(id.clone()),
                        format!("li-{ix}-{bix}").into(),
                    );
                    body = body.child(render_block(bid, inner, theme, on_open_link));
                }
                list = list.child(div().flex().items_start().gap_2().child(marker).child(body));
            }
            list.into_any_element()
        }
        MarkdownBlock::Blockquote(blocks) => {
            let mut q = div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .rounded_r(px(8.0))
                .border_l_2()
                .border_color(theme.border)
                .bg(theme.surface_2.opacity(0.6))
                .px_3()
                .py_2()
                .text_color(theme.muted);
            for (ix, inner) in blocks.into_iter().enumerate() {
                let bid = ElementId::NamedChild(Arc::new(id.clone()), format!("bq-{ix}").into());
                q = q.child(render_block(bid, inner, theme, on_open_link));
            }
            q.into_any_element()
        }
        MarkdownBlock::Table {
            alignments,
            headers,
            rows,
        } => {
            let mut table = div()
                .w_full()
                .overflow_x_scrollbar()
                .flex()
                .flex_col()
                .text_size(px(12.5));

            let mut header_row = div()
                .flex()
                .w_full()
                .border_b_1()
                .border_color(theme.border);
            for (cix, cell) in headers.iter().enumerate() {
                let cid = ElementId::NamedChild(Arc::new(id.clone()), format!("th-{cix}").into());
                let align = alignments.get(cix).copied().unwrap_or(TableAlign::None);
                header_row = header_row.child(
                    aligned_cell(align)
                        .flex_1()
                        .min_w(px(80.0))
                        .px_2()
                        .py(px(6.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted)
                        .child(render_spans(cid, cell, theme, on_open_link)),
                );
            }
            table = table.child(header_row);

            for (rix, row) in rows.iter().enumerate() {
                let mut row_el = div()
                    .flex()
                    .w_full()
                    .border_b_1()
                    .border_color(theme.border);
                for (cix, cell) in row.iter().enumerate() {
                    let cid = ElementId::NamedChild(
                        Arc::new(id.clone()),
                        format!("td-{rix}-{cix}").into(),
                    );
                    let align = alignments.get(cix).copied().unwrap_or(TableAlign::None);
                    row_el = row_el.child(
                        aligned_cell(align)
                            .flex_1()
                            .min_w(px(80.0))
                            .px_2()
                            .py(px(6.0))
                            .text_color(theme.text)
                            .child(render_spans(cid, cell, theme, on_open_link)),
                    );
                }
                table = table.child(row_el);
            }

            table.into_any_element()
        }
        MarkdownBlock::Rule => div()
            .my_1()
            .h(px(1.0))
            .w_full()
            .bg(theme.border)
            .into_any_element(),
    }
}

fn aligned_cell(align: TableAlign) -> gpui::Div {
    match align {
        TableAlign::Center => div().flex().justify_center(),
        TableAlign::Right => div().flex().justify_end(),
        TableAlign::Left | TableAlign::None => div().flex().justify_start(),
    }
}

fn render_spans(
    id: ElementId,
    spans: &[InlineSpan],
    theme: &OrqisTheme,
    on_open_link: &Option<LinkHandler>,
) -> AnyElement {
    let mut full = String::new();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut font_overrides: Vec<(Range<usize>, SharedString)> = Vec::new();
    let mut link_ranges: Vec<(Range<usize>, String)> = Vec::new();

    for span in spans {
        let start = full.len();
        full.push_str(&span.text);
        let end = full.len();
        if start == end {
            continue;
        }
        let range = start..end;

        let mut hl = HighlightStyle::default();
        let mut has_hl = false;

        if span.bold {
            hl.font_weight = Some(FontWeight::SEMIBOLD);
            has_hl = true;
        }
        if span.italic {
            hl.font_style = Some(FontStyle::Italic);
            has_hl = true;
        }
        if span.strikethrough {
            hl.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(theme.muted),
            });
            hl.color = Some(theme.muted);
            has_hl = true;
        }
        if span.code {
            hl.background_color = Some(theme.surface_2);
            font_overrides.push((range.clone(), SharedString::from(FONT_MONO)));
            has_hl = true;
        }
        if let Some(url) = &span.link {
            hl.color = Some(theme.brand);
            hl.underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(theme.brand),
                wavy: false,
            });
            link_ranges.push((range.clone(), url.clone()));
            has_hl = true;
        }

        if has_hl {
            highlights.push((range, hl));
        }
    }

    let mut styled = StyledText::new(full);
    if !highlights.is_empty() {
        styled = styled.with_highlights(highlights);
    }
    if !font_overrides.is_empty() {
        styled = styled.with_font_family_overrides(font_overrides);
    }

    if !link_ranges.is_empty() && on_open_link.is_some() {
        let cb = on_open_link.clone().unwrap();
        let urls: Vec<String> = link_ranges.iter().map(|(_, u)| u.clone()).collect();
        let ranges: Vec<Range<usize>> = link_ranges.into_iter().map(|(r, _)| r).collect();
        InteractiveText::new(id, styled)
            .on_click(ranges, move |ix, window, cx| {
                if let Some(url) = urls.get(ix) {
                    cb(url.clone(), window, cx);
                }
            })
            .into_any_element()
    } else {
        styled.into_any_element()
    }
}
