//! 应用更新变更日志（Markdown → 结构化文档）解析器。
//!
//! 无需修改后端接口：无论是 GitHub Releases 的 `body` 还是自有后端的 `releaseNotes`，
//! 只要是常见约定式 Markdown（导语 + `## 新功能 / ## 修复 / ## 升级提示` + `- **标题** 正文`），
//! 都能解析为卡片 / 分类胶囊 / 行内加粗列表；纯文本或编号列表则自动降级为干净列表。

/// 分类语义（决定胶囊配色与排版形态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionKind {
    Feature,
    Fix,
    Compat,
    Notice,
    Other,
}

/// 单条变更项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogItem {
    pub title: Option<String>,
    pub body: String,
}

/// 一个分类分组（对应一个 `## 标题`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogSection {
    pub kind: SectionKind,
    pub heading: String,
    pub items: Vec<ChangelogItem>,
}

/// 结构化变更日志文档。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangelogDoc {
    pub intro: Vec<String>,
    pub sections: Vec<ChangelogSection>,
}

impl ChangelogDoc {
    pub fn is_empty(&self) -> bool {
        self.intro.is_empty() && self.sections.is_empty()
    }
}

/// 解析 Markdown 或纯文本变更日志。
pub fn parse(raw: &str) -> ChangelogDoc {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut doc = ChangelogDoc::default();
    let mut has_h2 = false;
    let mut pending_intro: Vec<String> = Vec::new();
    let mut fallback_items: Vec<ChangelogItem> = Vec::new();
    let mut current_section: Option<ChangelogSection> = None;
    let mut active_para: Vec<String> = Vec::new();
    let mut skipped_leading_h1 = false;

    let flush_intro_para = |doc: &mut ChangelogDoc, buf: &mut Vec<String>| {
        if !buf.is_empty() {
            let joined = clean_inline(&buf.join(" "));
            if !joined.is_empty() {
                doc.intro.push(joined);
            }
            buf.clear();
        }
    };

    for raw_line in normalized.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            if !has_h2 {
                flush_intro_para(&mut doc, &mut active_para);
                flush_intro_para(&mut doc, &mut pending_intro);
            }
            continue;
        }

        // 跳过顶部冗余的 `# v1.2.2` / `# TrovePal ...` 一级标题
        if !has_h2 && doc.intro.is_empty() && !skipped_leading_h1 && trimmed.starts_with("# ") {
            skipped_leading_h1 = true;
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("## ") {
            flush_intro_para(&mut doc, &mut active_para);
            flush_intro_para(&mut doc, &mut pending_intro);
            has_h2 = true;
            if let Some(sec) = current_section.take() {
                if !sec.items.is_empty() {
                    doc.sections.push(sec);
                }
            }
            let heading = clean_heading(rest);
            let kind = classify_heading(&heading);
            current_section = Some(ChangelogSection {
                kind,
                heading,
                items: Vec::new(),
            });
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("### ") {
            let title = clean_inline(rest);
            if !title.is_empty() {
                let target = if let Some(sec) = current_section.as_mut() {
                    &mut sec.items
                } else {
                    &mut fallback_items
                };
                target.push(ChangelogItem {
                    title: Some(title),
                    body: String::new(),
                });
            }
            continue;
        }

        if let Some(item_text) = strip_bullet(trimmed) {
            if !has_h2 {
                flush_intro_para(&mut doc, &mut active_para);
                flush_intro_para(&mut doc, &mut pending_intro);
            }
            let item = parse_item(item_text);
            if let Some(sec) = current_section.as_mut() {
                sec.items.push(item);
            } else {
                fallback_items.push(item);
            }
            continue;
        }

        // 普通文本行：在有当前分组时优先追加到上一个条目；否则归入导语
        if let Some(sec) = current_section.as_mut() {
            let cleaned = clean_inline(trimmed);
            if !cleaned.is_empty() {
                if let Some(last) = sec.items.last_mut() {
                    if last.body.is_empty() {
                        last.body = cleaned;
                    } else {
                        last.body.push(' ');
                        last.body.push_str(&cleaned);
                    }
                } else {
                    sec.items.push(ChangelogItem {
                        title: None,
                        body: cleaned,
                    });
                }
            }
        } else if !fallback_items.is_empty() {
            let cleaned = clean_inline(trimmed);
            if !cleaned.is_empty() {
                if let Some(last) = fallback_items.last_mut() {
                    if last.body.is_empty() {
                        last.body = cleaned;
                    } else {
                        last.body.push(' ');
                        last.body.push_str(&cleaned);
                    }
                }
            }
        } else {
            active_para.push(trimmed.to_string());
        }
    }

    flush_intro_para(&mut doc, &mut active_para);
    flush_intro_para(&mut doc, &mut pending_intro);

    if let Some(sec) = current_section.take() {
        if !sec.items.is_empty() {
            doc.sections.push(sec);
        }
    }
    if !fallback_items.is_empty() {
        doc.sections.push(ChangelogSection {
            kind: SectionKind::Other,
            heading: String::new(),
            items: fallback_items,
        });
    }

    doc
}

fn clean_heading(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('#').trim();
    // 去掉开头的项目符号/常见装饰符
    let cleaned = trimmed
        .trim_start_matches(|c: char| {
            matches!(c, '•' | '·' | '-' | '*' | '✨' | '🐛' | '⚠' | '🔧' | '📌' | '🎉' | '⚡' | '📦')
                || c.is_whitespace()
        })
        .trim();
    clean_inline(cleaned)
}

fn classify_heading(heading: &str) -> SectionKind {
    let lower = heading.to_ascii_lowercase();
    if heading.contains("新功能")
        || heading.contains("新增")
        || heading.contains("功能")
        || lower.contains("feature")
        || lower.contains("added")
        || lower.contains("what's new")
    {
        return SectionKind::Feature;
    }
    if heading.contains("修复")
        || heading.contains("修正")
        || lower.contains("fix")
        || lower.contains("bug")
    {
        return SectionKind::Fix;
    }
    if heading.contains("升级提示")
        || heading.contains("注意")
        || heading.contains("提示")
        || heading.contains("警告")
        || heading.contains("破坏")
        || lower.contains("breaking")
        || lower.contains("upgrade")
        || lower.contains("notice")
        || lower.contains("warning")
    {
        return SectionKind::Notice;
    }
    if heading.contains("适配")
        || heading.contains("改进")
        || heading.contains("优化")
        || heading.contains("性能")
        || heading.contains("支持")
        || lower.contains("improve")
        || lower.contains("enhance")
        || lower.contains("compat")
        || lower.contains("perf")
        || lower.contains("change")
    {
        return SectionKind::Compat;
    }
    SectionKind::Other
}

fn strip_bullet(line: &str) -> Option<&str> {
    for prefix in ["- ", "* ", "• ", "· "] {
        if let Some(rest) = line.strip_prefix(prefix) {
            let t = rest.trim();
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    // 支持 `1. xxx` / `12. xxx` / `1) xxx`
    let digits = line.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && digits <= 3 {
        let rest = &line[digits..];
        if let Some(after) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            let t = after.trim();
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    None
}

fn parse_item(raw: &str) -> ChangelogItem {
    let trimmed = raw.trim();
    // 形式 1：`**短标题** 正文...` 或 `**短标题**：正文...`
    if let Some(after_open) = trimmed.strip_prefix("**") {
        if let Some(close) = after_open.find("**") {
            let title = clean_inline(&after_open[..close]);
            let rest = after_open[close + 2..]
                .trim_start_matches(|c: char| matches!(c, ':' | '：' | '-' | '—' | '–') || c.is_whitespace());
            let body = clean_inline(rest);
            if !title.is_empty() {
                return ChangelogItem {
                    title: Some(title),
                    body,
                };
            }
        }
    }

    // 形式 2：短前缀（≤20 字符且不含句末标点）+ `：` / `: `
    for sep in ['：', ':'] {
        if let Some(pos) = trimmed.find(sep) {
            let prefix = trimmed[..pos].trim();
            let suffix = trimmed[pos + sep.len_utf8()..].trim();
            if sep == ':' && !trimmed[pos + 1..].starts_with(' ') {
                continue;
            }
            let prefix_len = prefix.chars().count();
            let has_sentence_punct = prefix
                .chars()
                .any(|c| matches!(c, '。' | '！' | '？' | '.' | '!' | '?'));
            if prefix_len > 0 && prefix_len <= 20 && !has_sentence_punct && !suffix.is_empty() {
                return ChangelogItem {
                    title: Some(clean_inline(prefix)),
                    body: clean_inline(suffix),
                };
            }
        }
    }

    ChangelogItem {
        title: None,
        body: clean_inline(trimmed),
    }
}

/// 剥离常见行内 Markdown 语法：`**bold**`、`` `code` ``、`[label](url)`。
pub fn clean_inline(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw.trim();
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("**") {
            if let Some(end) = after.find("**") {
                out.push_str(&clean_inline(&after[..end]));
                rest = &after[end + 2..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                out.push_str(&after[..end]);
                rest = &after[end + 1..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix('[') {
            if let Some(mid) = after.find("](") {
                let label = &after[..mid];
                let url_part = &after[mid + 2..];
                if let Some(end) = url_part.find(')') {
                    out.push_str(label);
                    rest = &url_part[end + 1..];
                    continue;
                }
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_structured_markdown_changelog() {
        let md = "\
# v1.2.2

本版本重点修复了启动自检漏报，并新增冲突驱动一键禁用。

## 新功能
- **冲突驱动一键禁用** 检测到 `ACE-BOOT` 等驱动时，可先备份再禁用并支持随时恢复。
- **双语支持**：全部提示已接入 [i18n](https://example.com)。

## 修复
- **驱动自检漏报** 修复 `sc query` 参数错误导致误报的问题。

## 升级提示
- SWF 工具暂未开放，敬请期待。
";
        let doc = parse(md);
        assert_eq!(doc.intro.len(), 1);
        assert_eq!(doc.sections.len(), 3);
        assert_eq!(doc.sections[0].kind, SectionKind::Feature);
        assert_eq!(doc.sections[0].items.len(), 2);
        assert_eq!(doc.sections[0].items[0].title.as_deref(), Some("冲突驱动一键禁用"));
        assert!(doc.sections[0].items[0].body.contains("ACE-BOOT"));
        assert!(!doc.sections[0].items[0].body.contains('`'));
        assert_eq!(doc.sections[0].items[1].body, "全部提示已接入 i18n。");

        assert_eq!(doc.sections[1].kind, SectionKind::Fix);
        assert_eq!(doc.sections[2].kind, SectionKind::Notice);
        assert_eq!(doc.sections[2].items[0].title, None);
    }

    #[test]
    fn falls_back_cleanly_for_plain_numbered_notes() {
        let raw = "1. 修复模组列表滚动时的帧抖动\n2. 新增字体预览\n3. 更新说明支持展开";
        let doc = parse(raw);
        assert!(doc.intro.is_empty());
        assert_eq!(doc.sections.len(), 1);
        assert_eq!(doc.sections[0].kind, SectionKind::Other);
        assert!(doc.sections[0].heading.is_empty());
        assert_eq!(doc.sections[0].items.len(), 3);
        assert_eq!(doc.sections[0].items[0].body, "修复模组列表滚动时的帧抖动");
    }

    #[test]
    fn handles_subheadings_and_empty_input() {
        assert!(parse("   \n\r\n ").is_empty());
        let doc = parse("## Features\n### Live Preview\nAdded embedded preview.");
        assert_eq!(doc.sections.len(), 1);
        assert_eq!(doc.sections[0].kind, SectionKind::Feature);
        assert_eq!(doc.sections[0].items[0].title.as_deref(), Some("Live Preview"));
        assert_eq!(doc.sections[0].items[0].body, "Added embedded preview.");
    }
}
