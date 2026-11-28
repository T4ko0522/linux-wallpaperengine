use std::ops::Range;

use gpui_kit::{
    Div, FontStyle, FontWeight, HighlightStyle, Hsla, Rgba, StrikethroughStyle, StyledText,
    UnderlineStyle, div, prelude::*, px,
};
use html5ever::{QualName, local_name, namespace_url, ns, parse_fragment, tendril::TendrilSink};
use markup5ever_rcdom::{Node, NodeData, RcDom};

#[derive(Default)]
struct Paragraph {
    text: String,
    heading: Option<u8>,
    size_offset: i8,
    centered: bool,
    divider: bool,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
}

#[derive(Clone, Copy, Default)]
struct LabelStyle {
    highlight: HighlightStyle,
    size_offset: i8,
    centered: bool,
}

#[derive(Default)]
pub(crate) struct PropertyLabel {
    paragraphs: Vec<Paragraph>,
}

impl PropertyLabel {
    pub(crate) fn parse(label: &str) -> Self {
        if !label.contains(['<', '&']) {
            return Self {
                paragraphs: vec![Paragraph {
                    text: label.to_owned(),
                    ..Default::default()
                }],
            };
        }
        let dom = parse_fragment(
            RcDom::default(),
            Default::default(),
            QualName::new(None, ns!(html), local_name!("div")),
            Vec::new(),
        )
        .one(label);
        let mut builder = LabelBuilder::default();
        builder.visit(&dom.document, LabelStyle::default(), 0);
        builder.finish_paragraph();
        builder.label
    }

    pub(crate) fn plain_text(&self) -> String {
        self.paragraphs
            .iter()
            .filter(|paragraph| !paragraph.divider)
            .map(|paragraph| paragraph.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(crate) fn element(&self, outline: Hsla) -> Div {
        div()
            .flex()
            .flex_col()
            .min_w(px(0.))
            .children(self.paragraphs.iter().map(|paragraph| {
                if paragraph.divider {
                    return div().my_1().border_t_1().border_color(outline);
                }
                let font_size = paragraph.heading.map_or(16., |level| {
                    [22., 20., 18., 16., 14., 13.][usize::from(level - 1)]
                });
                div()
                    .min_w(px(0.))
                    .when(paragraph.centered, |line| line.text_center())
                    .when(paragraph.heading.is_some(), |line| {
                        line.font_weight(FontWeight::BOLD)
                    })
                    .when(paragraph.heading.is_some_and(|level| level <= 3), |line| {
                        line.pt_1()
                    })
                    .when(
                        paragraph.heading.is_some() || paragraph.size_offset != 0,
                        |line| {
                            line.text_size(px(font_size + f32::from(paragraph.size_offset) * 2.))
                        },
                    )
                    .child(
                        StyledText::new(paragraph.text.clone())
                            .with_highlights(paragraph.highlights.iter().cloned()),
                    )
            }))
    }
}

#[derive(Default)]
struct LabelBuilder {
    label: PropertyLabel,
    paragraph: Paragraph,
    pending_space: bool,
}

impl LabelBuilder {
    fn visit(&mut self, node: &Node, mut style: LabelStyle, depth: usize) {
        if depth == 64 {
            return;
        }
        if let NodeData::Text { contents } = &node.data {
            self.append(&contents.borrow(), style);
            return;
        }
        let mut starts_paragraph = false;
        if let NodeData::Element { name, attrs, .. } = &node.data {
            let tag = name.local.as_ref();
            let heading = match tag {
                "h1" => Some(1),
                "h2" => Some(2),
                "h3" => Some(3),
                "h4" => Some(4),
                "h5" => Some(5),
                "h6" => Some(6),
                _ => None,
            };
            starts_paragraph =
                heading.is_some() || matches!(tag, "p" | "div" | "li" | "blockquote" | "center");
            if starts_paragraph {
                self.finish_paragraph();
                self.paragraph.heading = heading;
            }
            match tag {
                "script" | "style" | "template" | "iframe" | "object" | "svg" => return,
                "br" => {
                    self.paragraph.text.push('\n');
                    self.pending_space = false;
                    return;
                }
                "hr" => {
                    self.finish_paragraph();
                    self.label.paragraphs.push(Paragraph {
                        divider: true,
                        ..Default::default()
                    });
                    return;
                }
                "center" => style.centered = true,
                "big" => style.size_offset = (style.size_offset + 1).min(2),
                "small" => style.size_offset = (style.size_offset - 1).max(-2),
                "font" => {
                    if let Some(color) = attrs
                        .borrow()
                        .iter()
                        .find(|attr| attr.name.local == local_name!("color"))
                        .and_then(|attr| Rgba::try_from(attr.value.as_ref()).ok())
                    {
                        style.highlight.color = Some(color.into());
                    }
                }
                "img" => {
                    if let Some(alt) = attrs
                        .borrow()
                        .iter()
                        .find(|attr| attr.name.local == local_name!("alt"))
                    {
                        self.append(&alt.value, style);
                    }
                }
                "b" | "strong" => style.highlight.font_weight = Some(FontWeight::BOLD),
                "i" | "em" => style.highlight.font_style = Some(FontStyle::Italic),
                "u" => {
                    style.highlight.underline = Some(UnderlineStyle {
                        thickness: px(1.),
                        ..Default::default()
                    })
                }
                "s" | "strike" | "del" => {
                    style.highlight.strikethrough = Some(StrikethroughStyle {
                        thickness: px(1.),
                        ..Default::default()
                    })
                }
                _ => {}
            }
        }
        for child in node.children.borrow().iter() {
            self.visit(child, style, depth + 1);
        }
        if starts_paragraph {
            self.finish_paragraph();
        }
    }

    fn append(&mut self, text: &str, style: LabelStyle) {
        let paragraph = &mut self.paragraph;
        let start = paragraph.text.len();
        for character in text.chars() {
            if character.is_ascii_whitespace() {
                self.pending_space = true;
                continue;
            }
            if self.pending_space && !paragraph.text.is_empty() && !paragraph.text.ends_with('\n') {
                paragraph.text.push(' ');
            }
            paragraph.text.push(character);
            self.pending_space = false;
        }
        let end = paragraph.text.len();
        if end > start {
            if paragraph.text[..start].trim().is_empty() {
                paragraph.size_offset = style.size_offset;
                paragraph.centered = style.centered;
            }
            if style.highlight != HighlightStyle::default() {
                paragraph.highlights.push((start..end, style.highlight));
            }
        }
    }

    fn finish_paragraph(&mut self) {
        let paragraph = std::mem::take(&mut self.paragraph);
        if !paragraph.text.trim().is_empty() {
            self.label.paragraphs.push(paragraph);
        }
        self.pending_space = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_heading_with_misnested_bold_tags() {
        let label = PropertyLabel::parse("<b><h4>Audio Visualizer</b></h4>");
        assert_eq!(label.plain_text(), "Audio Visualizer");
        assert_eq!(label.paragraphs[0].heading, Some(4));
    }

    #[test]
    fn preserves_inline_emphasis_and_decodes_entities() {
        let label = PropertyLabel::parse("<strong>雲 &amp; 雨</strong><br> Clear &lt; 5");
        assert_eq!(label.plain_text(), "雲 & 雨\nClear < 5");
        let [(range, style)] = label.paragraphs[0].highlights.as_slice() else {
            panic!("expected one bold range");
        };
        assert_eq!(&label.paragraphs[0].text[range.clone()], "雲 & 雨");
        assert_eq!(style.font_weight, Some(FontWeight::BOLD));
    }

    #[test]
    fn keeps_the_text_of_links_and_ignores_embedded_content() {
        let label = PropertyLabel::parse(
            "<h3>Clock Settings</h3><p><a href='https://example.com'>Details</a>\
             <script>hidden</script><img src='https://example.com/image.png'></p>",
        );
        assert_eq!(label.plain_text(), "Clock Settings\nDetails");
        assert_eq!(label.paragraphs[0].heading, Some(3));
    }
}
