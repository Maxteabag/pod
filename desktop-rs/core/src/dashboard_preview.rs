/// Extracts a concise readable text preview from an HTML dashboard document
/// (strips `<script>` and `<style>` blocks and collapses tags/whitespace).
pub fn html_text_preview(html: &str, max_chars: usize) -> String {
    let mut cleaned = String::with_capacity(html.len().min(4096));
    let bytes = html.as_bytes();
    let lower = html.to_ascii_lowercase();
    let mut i = 0;
    let mut in_tag = false;
    while i < bytes.len() {
        if !in_tag && lower[i..].starts_with("<script") {
            if let Some(end) = lower[i..].find("</script>") {
                i += end + 9;
                cleaned.push(' ');
                continue;
            }
            break;
        }
        if !in_tag && lower[i..].starts_with("<style") {
            if let Some(end) = lower[i..].find("</style>") {
                i += end + 8;
                cleaned.push(' ');
                continue;
            }
            break;
        }
        let ch = html[i..].chars().next().unwrap_or(' ');
        i += ch.len_utf8();
        match ch {
            '<' => {
                in_tag = true;
                cleaned.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => cleaned.push(ch),
            _ => {}
        }
    }
    let normalized = cleaned
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"");
    let compact: String = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= max_chars {
        compact
    } else {
        let prefix: String = compact.chars().take(max_chars).collect();
        format!("{}…", prefix.trim_end())
    }
}
