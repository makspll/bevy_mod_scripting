use std::borrow::Cow;

/// Escapes Markdown reserved characters in the given text.
fn escape_markdown(text: &str, escape: bool) -> String {
    if !escape {
        return text.to_string();
    }

    // Characters that should be escaped in markdown
    let escape_chars = r"\`*_{}[]()#+-.!";
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if escape_chars.contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// Trait for converting elements into markdown strings.
pub trait IntoMarkdown: std::fmt::Debug {
    fn to_markdown(&self, builder: &mut MarkdownBuilder);
}

/// Comprehensive enum representing various Markdown constructs.
#[derive(Debug)]
pub enum Markdown {
    Heading {
        level: u8,
        content: Box<dyn IntoMarkdown>,
    },
    Paragraph {
        text: String,
        code: bool,
    },
    Link {
        text: Box<dyn IntoMarkdown>,
        url: String,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<Box<dyn IntoMarkdown>>>,
    },
    Raw(String),
}

impl Markdown {
    pub fn new_paragraph(text: impl Into<String>) -> Self {
        Markdown::Paragraph {
            text: text.into(),
            code: false,
        }
    }

    pub fn code(self) -> Self {
        match self {
            Markdown::Paragraph { text, .. } => Markdown::Paragraph { text, code: true },
            _ => self,
        }
    }
}

impl IntoMarkdown for Markdown {
    fn to_markdown(&self, builder: &mut MarkdownBuilder) {
        match self {
            Markdown::Heading { level, content } => {
                // Clamp the header level to Markdown's 1-6.
                let clamped_level = level.clamp(&1, &6);
                let hashes = "#".repeat(*clamped_level as usize);
                builder.append(&hashes);
                builder.append(" ");
                builder.with_tight_inline(|builder| {
                    content.to_markdown(builder);
                });
            }
            Markdown::Paragraph { text, code } => {
                if *code {
                    // this might be a bug in the markdown renderer but we need to escape those for tables
                    builder.append(&format!("`{text}`"));
                } else {
                    builder.append(&escape_markdown(text, builder.escape));
                }
            }
            Markdown::Link { text, url } => {
                builder.append("[");
                builder.with_tight_inline(|builder| text.to_markdown(builder));
                builder.append("](");
                builder.append(&url.replace("\\", "/"));
                builder.append(")");
            }
            Markdown::Table { headers, rows } => {
                if rows.is_empty() {
                    return;
                }

                let header_line = format!("| {} |", headers.join(" | "));
                builder.append(&header_line);
                builder.append("\n");

                // Separator row:
                let separator_line = format!(
                    "|{}|\n",
                    headers
                        .iter()
                        .map(|_| " --- ")
                        .collect::<Vec<&str>>()
                        .join("|")
                );
                builder.append(&separator_line);

                for (row_idx, row) in rows.iter().enumerate() {
                    builder.append("| ");
                    for (i, cell) in row.iter().enumerate() {
                        builder.with_tight_inline(|builder| {
                            cell.to_markdown(builder);
                        });
                        if i < row.len() - 1 {
                            builder.append(" | ");
                        }
                    }
                    builder.append(" |");
                    if row_idx < rows.len() - 1 {
                        builder.append("\n");
                    }
                }
            }
            Markdown::Raw(text) => {
                builder.append(text);
            }
        }
        builder.separate();
    }
}

impl IntoMarkdown for &str {
    fn to_markdown(&self, builder: &mut MarkdownBuilder) {
        builder.append(&escape_markdown(self, builder.escape));
        builder.separate();
    }
}

impl IntoMarkdown for String {
    fn to_markdown(&self, builder: &mut MarkdownBuilder) {
        builder.append(&escape_markdown(self.as_ref(), builder.escape));
        builder.separate();
    }
}

impl IntoMarkdown for Cow<'_, str> {
    fn to_markdown(&self, builder: &mut MarkdownBuilder) {
        builder.append(&escape_markdown(self.as_ref(), builder.escape));
        builder.separate();
    }
}

impl IntoMarkdown for Box<dyn IntoMarkdown> {
    fn to_markdown(&self, builder: &mut MarkdownBuilder) {
        self.as_ref().to_markdown(builder)
    }
}

/// Usage: `markdown_vec![item1, item2, item3]`
/// Creates `Vec<dyn IntoMarkdown>`` from a list of items.
#[macro_export]
macro_rules! markdown_vec {
    ($($x:expr),*$(,)?) => {
        vec![$(
            Box::new($x) as Box<dyn IntoMarkdown>
        ),*]
    };
}

impl<T: IntoMarkdown> IntoMarkdown for Vec<T> {
    fn to_markdown(&self, builder: &mut MarkdownBuilder) {
        for item in self.iter() {
            item.to_markdown(builder);
        }
    }
}

/// Builder pattern for generating comprehensive Markdown documentation.
/// Now also doubles as the accumulator for the generated markdown.
#[derive(Clone, Debug)]
pub struct MarkdownBuilder {
    output: String,
    pub inline: bool,
    pub tight_inline: bool,
    pub escape: bool,
}

impl MarkdownBuilder {
    pub fn with_tight_inline<F: FnOnce(&mut MarkdownBuilder)>(&mut self, f: F) {
        let prev_inline = self.inline;
        let prev_tight_inline = self.tight_inline;
        self.tight_inline();
        f(self);
        self.inline = prev_inline;
        self.tight_inline = prev_tight_inline;
    }

    /// Creates a new MarkdownBuilder.
    pub fn new() -> Self {
        MarkdownBuilder {
            output: String::new(),
            inline: false,
            tight_inline: false,
            escape: true,
        }
    }

    // inserts the correct separator
    // this should be used after each element is added
    pub fn separate(&mut self) {
        self.output.push_str(self.separator());
    }

    fn separator(&self) -> &'static str {
        if self.inline {
            if self.tight_inline { "" } else { " " }
        } else {
            "\n\n"
        }
    }

    /// Disables or enables the automatic escaping of Markdown reserved characters.
    /// by default it is enabled.
    ///
    /// Will only affect elements which are escaped by default such as text.
    pub fn set_escape_mode(&mut self, escape: bool) -> &mut Self {
        self.escape = escape;
        self
    }

    /// Enables inline mode on top of disabling the automatic space separator.
    /// Each element will simply be concatenated without any separator.
    pub fn tight_inline(&mut self) -> &mut Self {
        self.inline = true;
        self.tight_inline = true;
        self
    }

    /// Appends raw text to the output without processing it.
    pub fn append(&mut self, text: &str) {
        self.output.push_str(text);
    }

    /// Adds a heading element (Levels from 1-6).
    pub fn heading(&mut self, level: u8, text: impl IntoMarkdown + 'static) -> &mut Self {
        Markdown::Heading {
            level: level.min(6),
            content: Box::new(text),
        }
        .to_markdown(self);
        self
    }

    /// Adds a raw markdown element
    pub fn raw(&mut self, text: impl Into<String>) -> &mut Self {
        self.append(&text.into());
        self
    }

    /// Adds a raw markdown block, separated from what follows it, so i.e. an HTML block doesn't swallow the next paragraph
    pub fn block(&mut self, text: impl Into<String>) -> &mut Self {
        self.append(&text.into());
        self.separate();
        self
    }

    /// Adds a paragraph element.
    pub fn text(&mut self, text: impl Into<String>) -> &mut Self {
        Markdown::new_paragraph(text).to_markdown(self);
        self
    }

    /// Adds a link element.
    pub fn link(&mut self, text: impl IntoMarkdown + 'static, url: impl Into<String>) -> &mut Self {
        Markdown::Link {
            text: Box::new(text),
            url: url.into(),
        }
        .to_markdown(self);
        self
    }

    /// Adds a table element via a mini builder.
    pub fn table(&mut self, f: impl FnOnce(&mut TableBuilder)) -> &mut Self {
        let mut builder = TableBuilder::new();
        f(&mut builder);
        log::info!("Table Builder: {builder:#?}");
        builder.build().to_markdown(self);
        self
    }

    /// Builds the markdown document as a single String by delegating the conversion
    /// of each element to its `into_markdown` implementation.
    pub fn build(&mut self) -> String {
        // replace inline placeholders with the characters they represent,
        // at the same time remove multiple consecutive placeholders
        self.output.clone()
    }
}

impl IntoMarkdown for MarkdownBuilder {
    fn to_markdown(&self, builder: &mut MarkdownBuilder) {
        builder.append(&self.output);
    }
}

/// Mini builder for constructing Markdown tables.
#[derive(Debug)]
pub struct TableBuilder {
    headers: Vec<String>,
    rows: Vec<Vec<Box<dyn IntoMarkdown>>>,
}

impl TableBuilder {
    /// Creates a new TableBuilder.
    pub fn new() -> Self {
        TableBuilder {
            headers: vec![],
            rows: vec![],
        }
    }

    /// Sets the headers for the table.
    pub fn headers(&mut self, headers: Vec<impl Into<String>>) -> &mut Self {
        self.headers = headers.into_iter().map(|h| h.into()).collect();
        self
    }

    /// Adds a row to the table.
    pub fn row(&mut self, row: Vec<impl IntoMarkdown + 'static>) -> &mut Self {
        self.rows.push(
            row.into_iter()
                .map(|r| Box::new(r) as Box<dyn IntoMarkdown>)
                .collect(),
        );
        self
    }

    /// Finalizes and builds the table as a Markdown variant.
    pub fn build(self) -> Markdown {
        Markdown::Table {
            headers: self.headers,
            rows: self.rows,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_markdown_builder() {
        let mut builder = MarkdownBuilder::new();
        let markdown = builder
            .heading(1, "Documentation Title *with special chars*")
            .text("This is the introduction with some _underscores_ and `backticks`.")
            .link("Rust Homepage", "https://www.rust-lang.org")
            .table(|table| {
                table
                    .headers(vec!["Header 1", "Header 2"])
                    .row(vec!["Row 1 Col 1", "Row 1 Col 2"])
                    .row(markdown_vec![
                        "Row 2 Col 1",
                        Markdown::new_paragraph("HashMap<String, A | B | C>").code()
                    ])
                    .row(markdown_vec![
                        "Hello",
                        Markdown::Link {
                            text: Box::new("iam a link"),
                            url: "to a thing".to_owned(),
                        }
                    ]);
            })
            .build();
        let expected = r#"
            # Documentation Title \*with special chars\*

            This is the introduction with some \_underscores\_ and \`backticks\`\.

            [Rust Homepage](https://www.rust-lang.org)

            | Header 1 | Header 2 |
            | --- | --- |
            | Row 1 Col 1 | Row 1 Col 2 |
            | Row 2 Col 1 | `HashMap<String, A | B | C>` |
            | Hello | [iam a link](to a thing) |
        "#;

        let trimmed_indentation_expected = expected
            .lines()
            .map(|line| line.trim())
            .collect::<Vec<&str>>()
            .join("\n");
        let trimmed_indentation_expected = trimmed_indentation_expected.trim();

        let trimmed_indentation_markdown = markdown
            .lines()
            .map(|line| line.trim())
            .collect::<Vec<&str>>()
            .join("\n");
        let trimmed_indentation_markdown = trimmed_indentation_markdown.trim();

        pretty_assertions::assert_eq!(trimmed_indentation_expected, trimmed_indentation_markdown);
    }
}
