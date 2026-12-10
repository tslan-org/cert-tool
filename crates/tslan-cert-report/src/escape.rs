//! Escaping text for the HTML report, the JUnit XML and the Markdown
//! summary. Everything a report prints that came from a test, the DUT or
//! the PICS goes through here.

/// Text for HTML, in an element or a quoted attribute.
pub fn html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

/// Whether XML 1.0 allows a character at all.
fn allowed_in_xml(character: char) -> bool {
    matches!(character, '\t' | '\n' | '\r')
        || ('\u{20}'..='\u{d7ff}').contains(&character)
        || ('\u{e000}'..='\u{fffd}').contains(&character)
        || character >= '\u{10000}'
}

/// Text for XML, in an element. Characters XML 1.0 does not allow become
/// U+FFFD.
pub fn xml_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            _ if allowed_in_xml(character) => escaped.push(character),
            _ => escaped.push('\u{fffd}'),
        }
    }
    escaped
}

/// Text for XML, in a double-quoted attribute: as in an element, with
/// quotes escaped too, and line breaks and tabs kept as references so a
/// parser does not fold them into spaces.
pub fn xml_attribute(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            '\n' => escaped.push_str("&#10;"),
            '\r' => escaped.push_str("&#13;"),
            '\t' => escaped.push_str("&#9;"),
            _ => escaped.push_str(&xml_text(character.encode_utf8(&mut [0; 4]))),
        }
    }
    escaped
}

/// Text for a cell of a Markdown table: no line breaks, and `|`, `<`,
/// `>`, `&` and backticks escaped so they show as written.
pub fn markdown_cell(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '|' => escaped.push_str("\\|"),
            '`' => escaped.push_str("\\`"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '&' => escaped.push_str("&amp;"),
            '\n' | '\r' => escaped.push(' '),
            _ => escaped.push(character),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_html() {
        assert_eq!(
            html(r#"<script>alert("x & 'y'")</script>"#),
            "&lt;script&gt;alert(&quot;x &amp; &#39;y&#39;&quot;)&lt;/script&gt;"
        );
        assert_eq!(html("−80 ns, §2.2"), "−80 ns, §2.2");
    }

    #[test]
    fn escapes_xml_text_and_drops_what_xml_cannot_hold() {
        assert_eq!(xml_text("a < b && c > d"), "a &lt; b &amp;&amp; c &gt; d");
        assert_eq!(xml_text("bell\u{7} nul\u{0}"), "bell\u{fffd} nul\u{fffd}");
        assert_eq!(xml_text("line\nnext\ttab"), "line\nnext\ttab");
        assert_eq!(xml_text("]]>"), "]]&gt;");
    }

    #[test]
    fn escapes_xml_attributes() {
        assert_eq!(
            xml_attribute("say \"hi\" & 'bye'\n<now>"),
            "say &quot;hi&quot; &amp; &apos;bye&apos;&#10;&lt;now&gt;"
        );
        assert_eq!(xml_attribute("\u{1b}[31m"), "\u{fffd}[31m");
    }

    #[test]
    fn escapes_markdown_cells() {
        assert_eq!(markdown_cell("a | b\n`c` <d>"), "a \\| b \\`c\\` &lt;d&gt;");
    }
}
