//! 调用宿主无状态大模型接口，将当日群聊记录提炼为结构化日报内容。

use nuono_plugin::llm::{PluginLlm, PluginLlmRequest, PluginLlmSlot};
use nuono_plugin::prelude::*;
use serde::Deserialize;

use crate::group_daily::store::{DaySnapshot, format_beijing_hhmm};

const MAX_TRANSCRIPT_CHARS: usize = 18_000;
const MAX_TOPICS: usize = 5;
const MAX_HIGHLIGHTS: usize = 5;

const SYSTEM_PROMPT: &str = "\
你是一名专业、客观且文笔精炼的中文社群日报编辑。\
请根据提供的单日群聊聊天记录，输出一份严格合法的 JSON 对象（不要输出任何 Markdown 解释或额外前后缀）。\
JSON 结构必须精确为：\
{\
  \"headline\": \"今日一句话总结，16~38字，高度概括今天讨论的核心焦点\",\
  \"topics\": [\
    {\
      \"title\": \"热点话题短标题，4~14字\",\
      \"summary\": \"客观凝练地总结讨论背景、核心观点或进展，30~80字\",\
      \"quote\": \"从记录中摘录一句最有代表性的群友原话（不要加书名号或引号；无合适原话可留空）\",\
      \"quote_author\": \"原话发言人昵称（与记录一致；无原话时留空）\"\
    }\
  ],\
  \"highlights\": [\
    \"提炼实用结论、群友共识、避坑提醒或重要信息，14~34字\"\
  ]\
}\
要求：\
1. topics 返回 1~5 条，按讨论热度与信息价值降序排列；\
2. highlights 返回 2~5 条真正有信息量的干货总结，避免空话套话；\
3. 严禁编造聊天记录中未出现的事实、人名或原话；\
4. 语言自然、直白、有节奏感，适合在移动端日报卡片阅读。";

/// 单条热点话题结构。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyTopic {
    pub title: String,
    pub summary: String,
    pub quote: String,
    pub quote_author: String,
}

/// 大模型提炼出的结构化群聊日报内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailySummary {
    pub headline: String,
    pub topics: Vec<DailyTopic>,
    pub highlights: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawSummary {
    #[serde(default)]
    headline: String,
    #[serde(default)]
    topics: Vec<RawTopic>,
    #[serde(default)]
    highlights: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawTopic {
    #[serde(default)]
    title: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    quote: String,
    #[serde(default)]
    quote_author: String,
}

/// 将当日发言整理为带时间戳的对话文本，超长时优先保留近期与分布均匀的样本。
#[must_use]
pub fn build_transcript(snapshot: &DaySnapshot) -> String {
    let mut lines = Vec::with_capacity(snapshot.messages.len());
    let mut total_chars = 0_usize;

    for msg in snapshot.messages.iter().rev() {
        let time = format_beijing_hhmm(msg.created_at_ms);
        let sender = clean_text(&msg.sender_name);
        let content = clean_text(&msg.text_content);
        let line = format!("[{time}] {sender}: {content}");
        let line_chars = line.chars().count() + 1;
        if total_chars + line_chars > MAX_TRANSCRIPT_CHARS && !lines.is_empty() {
            break;
        }
        total_chars += line_chars;
        lines.push(line);
    }
    lines.reverse();
    lines.join("\n")
}

/// 调用宿主大模型生成结构化群聊日报内容。
///
/// # Errors
/// 宿主大模型未启用、上游调用失败或响应无法解析为有效 JSON 时返回错误。
pub async fn summarize_group_day(
    llm: &PluginLlm,
    group_name: &str,
    snapshot: &DaySnapshot,
) -> NuonoResult<DailySummary> {
    let transcript = build_transcript(snapshot);
    let clean_group_name = clean_text(group_name);
    let user_prompt = format!(
        "群名称：{clean_group_name}\n\
         统计日期：{}\n\
         今日概况：总消息 {} 条，文本消息 {} 条，媒体消息 {} 条，活跃成员 {} 人。\n\n\
         以下为今日群聊发言记录：\n{transcript}",
        snapshot.date.format("%Y-%m-%d"),
        snapshot.total_messages,
        snapshot.text_messages,
        snapshot.media_messages,
        snapshot.active_members,
    );

    let response = llm
        .complete(
            PluginLlmRequest::new(user_prompt)
                .with_system_prompt(SYSTEM_PROMPT)
                .with_slot(PluginLlmSlot::Compact)
                .with_max_tokens(1800)
                .with_temperature(0.2),
        )
        .await?;

    parse_summary_json(&response.content)
}

/// 从模型返回文本中提取并规范化结构化日报 JSON（兼容代码块包裹与多余前后缀）。
///
/// # Errors
/// 找不到合法 JSON 对象或缺少核心摘要字段时返回错误。
pub fn parse_summary_json(raw: &str) -> NuonoResult<DailySummary> {
    let json_slice = extract_json_object(raw)
        .ok_or_else(|| NuonoError::Internal("大模型未返回可解析的日报 JSON 结构".into()))?;
    let sanitized = sanitize_json_string_controls(json_slice);
    let parsed: RawSummary = nuono_plugin::serde_json::from_str(&sanitized)
        .map_err(|err| NuonoError::Internal(format!("解析群聊日报 JSON 失败: {err}")))?;

    let headline = clean_text(&parsed.headline);
    let topics: Vec<DailyTopic> = parsed
        .topics
        .into_iter()
        .filter_map(|topic| {
            let title = clean_text(&topic.title);
            let summary = clean_text(&topic.summary);
            if title.is_empty() && summary.is_empty() {
                return None;
            }
            let quote = strip_quote_brackets(&clean_text(&topic.quote));
            let quote_author = clean_text(&topic.quote_author);
            Some(DailyTopic {
                title: if title.is_empty() {
                    "群内讨论".to_owned()
                } else {
                    title
                },
                summary,
                quote,
                quote_author,
            })
        })
        .take(MAX_TOPICS)
        .collect();

    let highlights: Vec<String> = parsed
        .highlights
        .into_iter()
        .map(|item| clean_text(&item))
        .filter(|item| !item.is_empty())
        .take(MAX_HIGHLIGHTS)
        .collect();

    if headline.is_empty() && topics.is_empty() && highlights.is_empty() {
        return Err(NuonoError::Internal("大模型返回的日报内容为空".into()));
    }

    let headline = if headline.is_empty() {
        topics
            .first()
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "今日群聊节奏轻松，大家围绕日常话题展开了交流".to_owned())
    } else {
        headline
    };

    Ok(DailySummary {
        headline,
        topics,
        highlights,
    })
}

fn extract_json_object(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    (end >= start).then_some(&trimmed[start..=end])
}

/// 修复模型输出中 JSON 字符串字面量内未转义的控制字符。
///
/// 部分模型在返回单行压缩结果或摘录原话时，会在引号内部直接输出真实换行、制表符
/// 或不可见控制字符，导致严格解析失败；这里按引号状态将其转义或剔除。
fn sanitize_json_string_controls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_string = false;
    let mut escaped = false;

    for ch in input.chars() {
        if !in_string {
            if ch == '"' {
                in_string = true;
            }
            out.push(ch);
            continue;
        }

        if escaped {
            escaped = false;
            match ch {
                '\n' => out.push('n'),
                '\r' => out.push('r'),
                '\t' => out.push('t'),
                c if c <= '\u{001F}' => {
                    out.pop();
                }
                other => out.push(other),
            }
            continue;
        }

        match ch {
            '\\' => {
                escaped = true;
                out.push(ch);
            }
            '"' => {
                in_string = false;
                out.push(ch);
            }
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c <= '\u{001F}' => {}
            other => out.push(other),
        }
    }

    out
}

fn clean_text(input: &str) -> String {
    let filtered: String = input
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    filtered.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_quote_brackets(input: &str) -> String {
    input
        .trim()
        .trim_start_matches(['「', '『', '“', '"'])
        .trim_end_matches(['」', '』', '”', '"'])
        .trim()
        .to_owned()
}
