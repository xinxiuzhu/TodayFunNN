//! 群聊日报长图纯 Rust 渲染器，基于 `nuono-canvas`，按内容动态测量高度并支持头像裁剪与矢量图标。

use std::collections::HashMap;
use std::sync::OnceLock;

use anyhow::{Context, Result};
use nuono_canvas::{
    Canvas, Color, FontBook, FontWeight, Image, LinearGradient, Point, Radius, Rect, Stroke,
    SvgIcon, TextAnchor, TextContext, TextOverflow, TextStyle,
};
use nuono_plugin::help::brand::NUONO_BRAND_WORDMARK_SVG;

use crate::group_daily::store::DaySnapshot;
use crate::group_daily::summary::DailySummary;

const FALLBACK_FONT_BYTES: &[u8] = include_bytes!("../../assets/deer/font.ttf");

const SVG_SPARKLES: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8L12 3z"/><path d="M19 15l.7 2.1L22 18l-2.3.9L19 21l-.7-2.1L16 18l2.3-.9L19 15z"/></svg>"##;
const SVG_CHART: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="12" width="4" height="8" rx="1"/><rect x="10" y="7" width="4" height="13" rx="1"/><rect x="17" y="4" width="4" height="16" rx="1"/></svg>"##;
const SVG_FLAME: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3c.5 3.2-2.5 5-2.5 8a4.5 4.5 0 0 0 9 0c0-2.5-1.5-4.5-3-6.5.2 1.8-.8 3-2 3.5C13.8 6 13.5 4.2 12 3z"/><path d="M8.5 14.5A3.5 3.5 0 0 0 12 18a3.5 3.5 0 0 0 3.5-3.5"/></svg>"##;
const SVG_BULB: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M9 18h6"/><path d="M10 22h4"/><path d="M12 2a7 7 0 0 0-4 12.7c.7.6 1 1.4 1 2.3h6c0-.9.3-1.7 1-2.3A7 7 0 0 0 12 2z"/></svg>"##;
const SVG_CALENDAR: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="5" width="18" height="16" rx="3"/><path d="M8 3v4M16 3v4M3 10h18"/></svg>"##;
const SVG_CLOCK: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/></svg>"##;
const SVG_CROWN: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#000"><path d="M3 17h18l-1.5-9-4.5 4-3-6-3 6-4.5-4L3 17zm1 2h16v2H4v-2z"/></svg>"##;
const SVG_CHAT: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a8 8 0 0 1-8 8H7l-4 2 1.2-3.6A8 8 0 1 1 21 12z"/></svg>"##;
const SVG_TEXT: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="16" height="16" rx="3"/><path d="M8 9h8M8 13h8M8 17h5"/></svg>"##;
const SVG_USERS: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><circle cx="9" cy="8" r="3.5"/><path d="M3 19a6 6 0 0 1 12 0"/><circle cx="17" cy="9" r="2.5"/><path d="M16 14a5 5 0 0 1 5 5"/></svg>"##;
const SVG_QUOTE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M4 6h16a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H9l-5 3V8a2 2 0 0 1 2-2z"/><path d="M8 11h8M8 14h5"/></svg>"##;
const SVG_BULLET: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 8v8M8 12h8"/></svg>"##;
const SVG_MEDAL: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="9" r="5"/><path d="M9 13.5 7 21l5-2.5L17 21l-2-7.5"/></svg>"##;

const CANVAS_WIDTH: u32 = 780;
const OUTER_PAD_X: f32 = 28.0;
const OUTER_PAD_TOP: f32 = 28.0;
const OUTER_PAD_BOTTOM: f32 = 52.0;
const CARD_WIDTH: f32 = CANVAS_WIDTH as f32 - OUTER_PAD_X * 2.0;
const CARD_PAD_X: f32 = 26.0;
const CARD_PAD_Y: f32 = 24.0;
const CARD_RADIUS: f32 = 22.0;
const SECTION_GAP: f32 = 18.0;

const HERO_HEIGHT: f32 = 216.0;
const KPI_HEIGHT: f32 = 114.0;
const KPI_GAP: f32 = 14.0;
const LEADERBOARD_ROW_HEIGHT: f32 = 56.0;
const AVATAR_SIZE: u32 = 38;

const OUTER_BG: Color = Color::rgb(249, 246, 241);
const CARD_BORDER: Color = Color::rgb(237, 231, 223);
const CARD_SHADOW: Color = Color::rgba(130, 114, 96, 16);
const INK_PRIMARY: Color = Color::rgb(30, 36, 51);
const INK_SECONDARY: Color = Color::rgb(86, 96, 114);
const INK_MUTED: Color = Color::rgb(138, 145, 158);
const DIVIDER_COLOR: Color = Color::rgb(242, 237, 230);

struct TopicPalette {
    num_color: Color,
    quote_bg: Color,
    quote_text: Color,
    quote_icon: Color,
}

const TOPIC_PALETTES: [TopicPalette; 5] = [
    TopicPalette {
        num_color: Color::rgb(230, 90, 102),
        quote_bg: Color::rgb(253, 241, 242),
        quote_text: Color::rgb(136, 58, 66),
        quote_icon: Color::rgb(219, 107, 118),
    },
    TopicPalette {
        num_color: Color::rgb(59, 130, 246),
        quote_bg: Color::rgb(239, 245, 255),
        quote_text: Color::rgb(46, 82, 136),
        quote_icon: Color::rgb(77, 139, 244),
    },
    TopicPalette {
        num_color: Color::rgb(139, 92, 246),
        quote_bg: Color::rgb(244, 240, 255),
        quote_text: Color::rgb(87, 63, 143),
        quote_icon: Color::rgb(142, 102, 238),
    },
    TopicPalette {
        num_color: Color::rgb(16, 168, 122),
        quote_bg: Color::rgb(235, 250, 244),
        quote_text: Color::rgb(34, 110, 85),
        quote_icon: Color::rgb(29, 168, 124),
    },
    TopicPalette {
        num_color: Color::rgb(229, 147, 23),
        quote_bg: Color::rgb(255, 247, 230),
        quote_text: Color::rgb(140, 90, 22),
        quote_icon: Color::rgb(224, 148, 36),
    },
];

const AVATAR_FALLBACK_COLORS: [Color; 6] = [
    Color::rgb(96, 125, 234),
    Color::rgb(52, 168, 136),
    Color::rgb(227, 120, 96),
    Color::rgb(146, 108, 224),
    Color::rgb(224, 152, 62),
    Color::rgb(78, 156, 212),
];

struct ReportAssets {
    fonts: FontBook,
    sparkles: SvgIcon,
    chart: SvgIcon,
    flame: SvgIcon,
    bulb: SvgIcon,
    calendar: SvgIcon,
    clock: SvgIcon,
    crown: SvgIcon,
    chat: SvgIcon,
    text_doc: SvgIcon,
    users: SvgIcon,
    quote: SvgIcon,
    bullet: SvgIcon,
    medal: SvgIcon,
    wordmark: SvgIcon,
}

static REPORT_ASSETS: OnceLock<ReportAssets> = OnceLock::new();

fn report_assets() -> Result<&'static ReportAssets> {
    if let Some(assets) = REPORT_ASSETS.get() {
        return Ok(assets);
    }

    let mut fonts = nuono_plugin::help::default_font_book().clone();
    fonts.load_bytes(FALLBACK_FONT_BYTES);

    let load_icon = |bytes: &[u8], size: u32| -> Result<SvgIcon> {
        SvgIcon::from_bytes_padded(bytes, size, size, 1.0).context("加载日报内嵌矢量图标失败")
    };

    let built = ReportAssets {
        fonts,
        sparkles: load_icon(SVG_SPARKLES, 18)?,
        chart: load_icon(SVG_CHART, 18)?,
        flame: load_icon(SVG_FLAME, 18)?,
        bulb: load_icon(SVG_BULB, 18)?,
        calendar: load_icon(SVG_CALENDAR, 15)?,
        clock: load_icon(SVG_CLOCK, 15)?,
        crown: load_icon(SVG_CROWN, 16)?,
        chat: load_icon(SVG_CHAT, 15)?,
        text_doc: load_icon(SVG_TEXT, 15)?,
        users: load_icon(SVG_USERS, 15)?,
        quote: load_icon(SVG_QUOTE, 15)?,
        bullet: load_icon(SVG_BULLET, 16)?,
        medal: load_icon(SVG_MEDAL, 16)?,
        wordmark: SvgIcon::from_bytes(NUONO_BRAND_WORDMARK_SVG, 88, 17)
            .context("加载 Nuono 页脚字标失败")?,
    };
    Ok(REPORT_ASSETS.get_or_init(|| built))
}

/// 渲染群聊日报长图所需的全部数据。
pub struct DailyReportCardData<'a> {
    pub group_name: &'a str,
    pub subtitle: &'a str,
    pub date_label: &'a str,
    pub time_range_label: &'a str,
    pub snapshot: &'a DaySnapshot,
    pub summary: &'a DailySummary,
    /// `user_id -> 头像图像` 映射；未命中的成员自动渲染首字圆形头像。
    pub avatars: &'a HashMap<String, Image>,
}

struct MeasuredTopic {
    title_h: f32,
    summary_h: f32,
    quote_text: Option<String>,
    quote_box_h: f32,
    total_h: f32,
}

/// 绘制群聊日报长图并返回预乘 RGBA 图像。
pub fn render_daily_report(data: &DailyReportCardData<'_>) -> Result<Image> {
    let assets = report_assets()?;
    let mut text_ctx = assets.fonts.create_context();

    let content_w = CARD_WIDTH - CARD_PAD_X * 2.0;

    // 1. 测量「今日一句话」高度
    let headline_style = TextStyle::new(22.5, INK_PRIMARY)
        .weight(FontWeight::Bold)
        .line_height(33.0)
        .max_width(content_w)
        .overflow(TextOverflow::Wrap)
        .anchor(TextAnchor::LeftTop);
    let headline_metrics = text_ctx.measure(&data.summary.headline, &headline_style);
    let headline_card_h = CARD_PAD_Y + 34.0 + 12.0 + headline_metrics.height.max(33.0) + CARD_PAD_Y;

    // 2. 计算「本群今日数据」高度
    let top_count = data.snapshot.top_members.len();
    let leaderboard_h = if top_count > 0 {
        22.0 + 26.0 + 8.0 + (top_count as f32) * LEADERBOARD_ROW_HEIGHT
    } else {
        0.0
    };
    let stats_card_h = CARD_PAD_Y + 38.0 + 18.0 + KPI_HEIGHT + leaderboard_h + CARD_PAD_Y;

    // 3. 测量「热点话题」各条高度
    let topic_col_x = 52.0;
    let topic_text_w = content_w - topic_col_x;
    let quote_inner_w = topic_text_w - 44.0;

    let topic_title_style = TextStyle::new(20.0, INK_PRIMARY)
        .weight(FontWeight::Bold)
        .line_height(28.0)
        .max_width(topic_text_w)
        .overflow(TextOverflow::Wrap)
        .anchor(TextAnchor::LeftTop);
    let topic_summary_style = TextStyle::new(16.0, INK_SECONDARY)
        .line_height(24.5)
        .max_width(topic_text_w)
        .overflow(TextOverflow::Wrap)
        .anchor(TextAnchor::LeftTop);

    let mut measured_topics = Vec::with_capacity(data.summary.topics.len());
    let mut topics_body_h = 0.0_f32;
    for (idx, topic) in data.summary.topics.iter().enumerate() {
        let palette = &TOPIC_PALETTES[idx % TOPIC_PALETTES.len()];
        let title_h = text_ctx
            .measure(&topic.title, &topic_title_style)
            .height
            .max(28.0);
        let summary_h = if topic.summary.is_empty() {
            0.0
        } else {
            text_ctx
                .measure(&topic.summary, &topic_summary_style)
                .height
                .max(24.0)
        };
        let quote_text = (!topic.quote.is_empty()).then(|| {
            if topic.quote_author.is_empty() {
                format!("「{}」", topic.quote)
            } else {
                format!("「{}」 — {}", topic.quote, topic.quote_author)
            }
        });
        let quote_box_h = if let Some(ref qt) = quote_text {
            let q_style = TextStyle::new(15.0, palette.quote_text)
                .line_height(22.0)
                .max_width(quote_inner_w)
                .overflow(TextOverflow::Wrap)
                .anchor(TextAnchor::LeftTop);
            let qm = text_ctx.measure(qt, &q_style);
            qm.height.max(22.0) + 20.0
        } else {
            0.0
        };

        let mut total_h = title_h;
        if summary_h > 0.0 {
            total_h += 6.0 + summary_h;
        }
        if quote_box_h > 0.0 {
            total_h += 10.0 + quote_box_h;
        }
        if idx > 0 {
            topics_body_h += 22.0;
        }
        topics_body_h += total_h;
        measured_topics.push(MeasuredTopic {
            title_h,
            summary_h,
            quote_text,
            quote_box_h,
            total_h,
        });
    }
    let topics_card_h = if measured_topics.is_empty() {
        0.0
    } else {
        CARD_PAD_Y + 38.0 + 20.0 + topics_body_h + CARD_PAD_Y
    };

    // 4. 测量「精华总结」各条目高度
    let highlight_text_w = content_w - 50.0;
    let highlight_style = TextStyle::new(16.5, Color::rgb(46, 39, 30))
        .weight(FontWeight::Bold)
        .line_height(24.0)
        .max_width(highlight_text_w)
        .overflow(TextOverflow::Wrap)
        .anchor(TextAnchor::LeftTop);
    let mut highlight_heights = Vec::with_capacity(data.summary.highlights.len());
    let mut highlights_body_h = 0.0_f32;
    for (idx, item) in data.summary.highlights.iter().enumerate() {
        let hm = text_ctx.measure(item, &highlight_style);
        let box_h = hm.height.max(24.0) + 22.0;
        if idx > 0 {
            highlights_body_h += 10.0;
        }
        highlights_body_h += box_h;
        highlight_heights.push(box_h);
    }
    let highlights_card_h = if highlight_heights.is_empty() {
        0.0
    } else {
        CARD_PAD_Y + 38.0 + 18.0 + highlights_body_h + CARD_PAD_Y
    };

    // 5. 计算画布总高度并创建画布
    let mut total_h =
        OUTER_PAD_TOP + HERO_HEIGHT + SECTION_GAP + headline_card_h + SECTION_GAP + stats_card_h;
    if topics_card_h > 0.0 {
        total_h += SECTION_GAP + topics_card_h;
    }
    if highlights_card_h > 0.0 {
        total_h += SECTION_GAP + highlights_card_h;
    }
    total_h += OUTER_PAD_BOTTOM;

    let canvas_height = (total_h.ceil() as u32).clamp(640, 8192);
    let mut canvas =
        Canvas::new(CANVAS_WIDTH, canvas_height, OUTER_BG).context("创建群聊日报画布失败")?;

    let mut cursor_y = OUTER_PAD_TOP;

    // ━━━ 区块 1：顶部柔彩头图卡片 ━━━
    draw_hero_card(&mut canvas, &mut text_ctx, assets, data, cursor_y);
    cursor_y += HERO_HEIGHT + SECTION_GAP;

    // ━━━ 区块 2：今日一句话 ━━━
    draw_white_card(&mut canvas, cursor_y, headline_card_h);
    let inner_x = OUTER_PAD_X + CARD_PAD_X;
    let mut y = cursor_y + CARD_PAD_Y;
    draw_icon_badge(
        &mut canvas,
        &assets.sparkles,
        inner_x,
        y,
        28.0,
        Color::rgb(239, 234, 255),
        Color::rgb(124, 92, 250),
    );
    let label_style = TextStyle::new(15.5, Color::rgb(120, 96, 210))
        .weight(FontWeight::Bold)
        .anchor(TextAnchor::LeftCenter);
    canvas.draw_text_with_context(
        &mut text_ctx,
        "今日一句话",
        inner_x + 36.0,
        y + 14.0,
        &label_style,
    );
    y += 34.0 + 12.0;
    canvas.draw_text_with_context(
        &mut text_ctx,
        &data.summary.headline,
        inner_x,
        y,
        &headline_style,
    );
    cursor_y += headline_card_h + SECTION_GAP;

    // ━━━ 区块 3：本群今日数据 + Top 5 活跃成员 ━━━
    draw_white_card(&mut canvas, cursor_y, stats_card_h);
    y = cursor_y + CARD_PAD_Y;
    draw_icon_badge(
        &mut canvas,
        &assets.chart,
        inner_x,
        y,
        34.0,
        Color::rgb(234, 241, 255),
        Color::rgb(59, 102, 245),
    );
    let section_title_style = TextStyle::new(21.0, INK_PRIMARY)
        .weight(FontWeight::Bold)
        .anchor(TextAnchor::LeftCenter);
    canvas.draw_text_with_context(
        &mut text_ctx,
        "本群今日数据",
        inner_x + 44.0,
        y + 17.0,
        &section_title_style,
    );

    // 右上角「媒体 N 条」胶囊
    let media_label = format!("媒体 {} 条", data.snapshot.media_messages);
    let media_style = TextStyle::new(14.0, Color::rgb(52, 92, 224))
        .weight(FontWeight::Bold)
        .anchor(TextAnchor::Center);
    let media_w = text_ctx.measure(&media_label, &media_style).width + 26.0;
    let media_x = OUTER_PAD_X + CARD_WIDTH - CARD_PAD_X - media_w;
    canvas.fill_rounded_rect(
        Rect::new(media_x, y + 3.0, media_w, 28.0),
        Radius::uniform(14.0),
        Color::rgb(234, 242, 255),
    );
    canvas.draw_text_with_context(
        &mut text_ctx,
        &media_label,
        media_x + media_w / 2.0,
        y + 17.0,
        &media_style,
    );

    // 三列 KPI 卡片
    y += 38.0 + 18.0;
    let kpi_w = (content_w - KPI_GAP * 2.0) / 3.0;
    let kpis = [
        (
            &assets.chat,
            "总消息",
            data.snapshot.total_messages.to_string(),
            "条",
            Color::rgb(238, 243, 255),
            Color::rgb(78, 101, 148),
            Color::rgb(47, 92, 224),
        ),
        (
            &assets.text_doc,
            "文本消息",
            data.snapshot.text_messages.to_string(),
            "条",
            Color::rgb(234, 248, 242),
            Color::rgb(46, 115, 93),
            Color::rgb(18, 138, 98),
        ),
        (
            &assets.users,
            "活跃成员",
            data.snapshot.active_members.to_string(),
            "人",
            Color::rgb(255, 244, 226),
            Color::rgb(144, 100, 38),
            Color::rgb(198, 122, 18),
        ),
    ];
    for (idx, (icon, label, value, unit, bg, label_color, val_color)) in kpis.iter().enumerate() {
        let kx = inner_x + (idx as f32) * (kpi_w + KPI_GAP);
        canvas.fill_rounded_rect(
            Rect::new(kx, y, kpi_w, KPI_HEIGHT),
            Radius::uniform(16.0),
            *bg,
        );
        canvas.paste_svg_tinted(icon, (kx + 16.0) as i32, (y + 16.0) as i32, *label_color);
        let k_label_style = TextStyle::new(14.5, *label_color)
            .weight(FontWeight::Bold)
            .anchor(TextAnchor::LeftCenter);
        canvas.draw_text_with_context(&mut text_ctx, label, kx + 38.0, y + 23.5, &k_label_style);

        let k_val_style = TextStyle::new(38.0, *val_color)
            .weight(FontWeight::Bold)
            .anchor(TextAnchor::LeftBottom);
        let val_w = text_ctx.measure(value, &k_val_style).width;
        canvas.draw_text_with_context(&mut text_ctx, value, kx + 16.0, y + 96.0, &k_val_style);

        let k_unit_style = TextStyle::new(16.0, *val_color)
            .weight(FontWeight::Bold)
            .anchor(TextAnchor::LeftBottom);
        canvas.draw_text_with_context(
            &mut text_ctx,
            unit,
            kx + 16.0 + val_w + 5.0,
            y + 92.0,
            &k_unit_style,
        );
    }

    // Top 5 活跃成员榜
    if !data.snapshot.top_members.is_empty() {
        y += KPI_HEIGHT + 22.0;
        canvas.paste_svg_tinted(
            &assets.medal,
            inner_x as i32,
            (y + 3.0) as i32,
            Color::rgb(180, 140, 72),
        );
        let top_title_style = TextStyle::new(15.0, INK_MUTED)
            .weight(FontWeight::Bold)
            .anchor(TextAnchor::LeftCenter);
        canvas.draw_text_with_context(
            &mut text_ctx,
            "活跃成员 Top 5",
            inner_x + 22.0,
            y + 11.0,
            &top_title_style,
        );
        y += 26.0 + 8.0;

        let name_style = TextStyle::new(18.0, INK_PRIMARY)
            .weight(FontWeight::Bold)
            .max_width(content_w - 200.0)
            .overflow(TextOverflow::Ellipsis { max_lines: 1 })
            .anchor(TextAnchor::LeftCenter);
        let count_num_style = TextStyle::new(21.0, INK_PRIMARY)
            .weight(FontWeight::Bold)
            .anchor(TextAnchor::RightCenter);
        let count_unit_style = TextStyle::new(14.0, INK_MUTED).anchor(TextAnchor::RightCenter);

        for (idx, member) in data.snapshot.top_members.iter().enumerate() {
            if idx > 0 {
                canvas.stroke_line(
                    Point::new(inner_x, y),
                    Point::new(inner_x + content_w, y),
                    Stroke::new(1.0, DIVIDER_COLOR),
                );
            }
            let mid_y = y + LEADERBOARD_ROW_HEIGHT / 2.0;

            // 名次图标或数字
            match idx {
                0 => draw_rank_badge(
                    &mut canvas,
                    &assets.crown,
                    inner_x + 15.0,
                    mid_y,
                    Color::rgb(254, 243, 199),
                    Color::rgb(217, 150, 18),
                ),
                1 => draw_rank_badge(
                    &mut canvas,
                    &assets.crown,
                    inner_x + 15.0,
                    mid_y,
                    Color::rgb(238, 242, 247),
                    Color::rgb(122, 134, 154),
                ),
                2 => draw_rank_badge(
                    &mut canvas,
                    &assets.crown,
                    inner_x + 15.0,
                    mid_y,
                    Color::rgb(253, 236, 222),
                    Color::rgb(194, 114, 56),
                ),
                _ => {
                    let rank_style = TextStyle::new(17.0, INK_MUTED)
                        .weight(FontWeight::Bold)
                        .anchor(TextAnchor::Center);
                    canvas.draw_text_with_context(
                        &mut text_ctx,
                        &(idx + 1).to_string(),
                        inner_x + 15.0,
                        mid_y,
                        &rank_style,
                    );
                }
            }

            // 圆形头像（或首字彩色圆形占位头像）
            let avatar_x = (inner_x + 42.0) as i32;
            let avatar_y = (mid_y - AVATAR_SIZE as f32 / 2.0) as i32;
            if let Some(avatar_img) = data.avatars.get(&member.user_id) {
                let _ = canvas.paste_circle(avatar_img, avatar_x, avatar_y, AVATAR_SIZE);
            } else {
                draw_fallback_avatar(
                    &mut canvas,
                    &mut text_ctx,
                    inner_x + 42.0 + AVATAR_SIZE as f32 / 2.0,
                    mid_y,
                    &member.display_name,
                    idx,
                );
            }

            // 群友展示名
            canvas.draw_text_with_context(
                &mut text_ctx,
                &member.display_name,
                inner_x + 94.0,
                mid_y,
                &name_style,
            );

            // 右侧发言条数
            let right_x = inner_x + content_w;
            canvas.draw_text_with_context(
                &mut text_ctx,
                "条",
                right_x,
                mid_y + 1.0,
                &count_unit_style,
            );
            canvas.draw_text_with_context(
                &mut text_ctx,
                &member.message_count.to_string(),
                right_x - 20.0,
                mid_y,
                &count_num_style,
            );

            y += LEADERBOARD_ROW_HEIGHT;
        }
    }
    cursor_y += stats_card_h + SECTION_GAP;

    // ━━━ 区块 4：热点话题 ━━━
    if topics_card_h > 0.0 {
        draw_white_card(&mut canvas, cursor_y, topics_card_h);
        y = cursor_y + CARD_PAD_Y;
        draw_icon_badge(
            &mut canvas,
            &assets.flame,
            inner_x,
            y,
            34.0,
            Color::rgb(253, 238, 239),
            Color::rgb(230, 90, 102),
        );
        canvas.draw_text_with_context(
            &mut text_ctx,
            "热点话题",
            inner_x + 44.0,
            y + 17.0,
            &section_title_style,
        );
        y += 38.0 + 20.0;

        for (idx, (topic, measured)) in data
            .summary
            .topics
            .iter()
            .zip(measured_topics.iter())
            .enumerate()
        {
            if idx > 0 {
                y += 22.0;
            }
            let palette = &TOPIC_PALETTES[idx % TOPIC_PALETTES.len()];
            let num_label = format!("{:02}", idx + 1);
            let num_style = TextStyle::new(28.0, palette.num_color)
                .weight(FontWeight::Bold)
                .anchor(TextAnchor::LeftTop);
            canvas.draw_text_with_context(&mut text_ctx, &num_label, inner_x, y - 2.0, &num_style);

            let tx = inner_x + topic_col_x;
            let mut ty = y;
            canvas.draw_text_with_context(&mut text_ctx, &topic.title, tx, ty, &topic_title_style);
            ty += measured.title_h;

            if measured.summary_h > 0.0 {
                ty += 6.0;
                canvas.draw_text_with_context(
                    &mut text_ctx,
                    &topic.summary,
                    tx,
                    ty,
                    &topic_summary_style,
                );
                ty += measured.summary_h;
            }

            if let Some(ref qt) = measured.quote_text {
                ty += 10.0;
                canvas.fill_rounded_rect(
                    Rect::new(tx, ty, topic_text_w, measured.quote_box_h),
                    Radius::uniform(12.0),
                    palette.quote_bg,
                );
                canvas.paste_svg_tinted(
                    &assets.quote,
                    (tx + 12.0) as i32,
                    (ty + 13.0) as i32,
                    palette.quote_icon,
                );
                let q_style = TextStyle::new(15.0, palette.quote_text)
                    .line_height(22.0)
                    .max_width(quote_inner_w)
                    .overflow(TextOverflow::Wrap)
                    .anchor(TextAnchor::LeftTop);
                canvas.draw_text_with_context(&mut text_ctx, qt, tx + 34.0, ty + 10.0, &q_style);
            }

            y += measured.total_h;
        }
        cursor_y += topics_card_h + SECTION_GAP;
    }

    // ━━━ 区块 5：精华总结 ━━━
    if highlights_card_h > 0.0 {
        draw_white_card(&mut canvas, cursor_y, highlights_card_h);
        y = cursor_y + CARD_PAD_Y;
        draw_icon_badge(
            &mut canvas,
            &assets.bulb,
            inner_x,
            y,
            34.0,
            Color::rgb(254, 245, 224),
            Color::rgb(217, 138, 22),
        );
        canvas.draw_text_with_context(
            &mut text_ctx,
            "精华总结",
            inner_x + 44.0,
            y + 17.0,
            &section_title_style,
        );
        y += 38.0 + 18.0;

        for (idx, (item, &box_h)) in data
            .summary
            .highlights
            .iter()
            .zip(highlight_heights.iter())
            .enumerate()
        {
            if idx > 0 {
                y += 10.0;
            }
            canvas.fill_rounded_rect(
                Rect::new(inner_x, y, content_w, box_h),
                Radius::uniform(12.0),
                Color::rgb(250, 241, 221),
            );
            canvas.paste_svg_tinted(
                &assets.bullet,
                (inner_x + 14.0) as i32,
                (y + 14.0) as i32,
                Color::rgb(198, 134, 34),
            );
            canvas.draw_text_with_context(
                &mut text_ctx,
                item,
                inner_x + 38.0,
                y + 11.0,
                &highlight_style,
            );
            y += box_h;
        }
    }

    // 页脚居中绘制 Nuono 品牌字标
    let wm_x = ((CANVAS_WIDTH - assets.wordmark.width()) / 2) as i32;
    let wm_y = canvas_height as i32 - 33;
    canvas.paste_svg_tinted(&assets.wordmark, wm_x, wm_y, Color::rgb(166, 158, 146));

    Ok(canvas.into_image())
}

fn draw_hero_card(
    canvas: &mut Canvas,
    text_ctx: &mut TextContext,
    assets: &ReportAssets,
    data: &DailyReportCardData<'_>,
    y: f32,
) {
    let hero_rect = Rect::new(OUTER_PAD_X, y, CARD_WIDTH, HERO_HEIGHT);
    // 柔彩底图卡片投影
    canvas.fill_rounded_rect(
        Rect::new(OUTER_PAD_X, y + 3.0, CARD_WIDTH, HERO_HEIGHT),
        Radius::uniform(CARD_RADIUS),
        CARD_SHADOW,
    );

    // 淡蓝紫到暖杏色的对角柔和渐变
    let gradient = LinearGradient::new(
        Point::new(OUTER_PAD_X, y),
        Point::new(OUTER_PAD_X + CARD_WIDTH, y + HERO_HEIGHT),
    )
    .stop(0.0, Color::rgb(232, 237, 255))
    .stop(0.55, Color::rgb(245, 237, 252))
    .stop(1.0, Color::rgb(252, 234, 217));
    canvas.fill_linear_gradient(hero_rect, Radius::uniform(CARD_RADIUS), &gradient);

    // 右侧装饰光斑与几何圆环（全部位于卡片安全边界内）
    let right_x = OUTER_PAD_X + CARD_WIDTH;
    canvas.fill_circle(
        right_x - 86.0,
        y + 72.0,
        62.0,
        Color::rgba(196, 208, 255, 70),
    );
    canvas.fill_circle(
        right_x - 140.0,
        y + 168.0,
        42.0,
        Color::rgba(253, 200, 148, 72),
    );
    canvas.fill_circle(
        right_x - 165.0,
        y + 48.0,
        6.5,
        Color::rgba(244, 86, 108, 220),
    );
    canvas.stroke_circle(
        right_x - 74.0,
        y + 106.0,
        22.0,
        Stroke::new(3.5, Color::rgba(62, 188, 152, 205)),
    );
    canvas.fill_circle(
        right_x - 36.0,
        y + 186.0,
        4.5,
        Color::rgba(59, 102, 245, 220),
    );

    canvas.stroke_rounded_rect(
        hero_rect,
        Radius::uniform(CARD_RADIUS),
        Stroke::new(1.2, Color::rgba(255, 255, 255, 190)),
    );

    let ix = OUTER_PAD_X + CARD_PAD_X;

    // 顶部品牌标识行
    draw_icon_badge(
        canvas,
        &assets.sparkles,
        ix,
        y + 22.0,
        28.0,
        Color::rgba(255, 255, 255, 225),
        Color::rgb(82, 108, 232),
    );
    let brand_style = TextStyle::new(15.5, Color::rgb(68, 78, 106))
        .weight(FontWeight::Bold)
        .anchor(TextAnchor::LeftCenter);
    canvas.draw_text_with_context(
        text_ctx,
        "Nuono · 今日系列",
        ix + 36.0,
        y + 36.0,
        &brand_style,
    );

    // 副标题
    let sub_style = TextStyle::new(17.0, Color::rgb(95, 112, 166))
        .weight(FontWeight::Bold)
        .max_width(CARD_WIDTH - 190.0)
        .overflow(TextOverflow::Ellipsis { max_lines: 1 })
        .anchor(TextAnchor::LeftTop);
    canvas.draw_text_with_context(text_ctx, data.subtitle, ix, y + 66.0, &sub_style);

    // 群名大标题
    let title_style = TextStyle::new(40.0, INK_PRIMARY)
        .weight(FontWeight::Bold)
        .max_width(CARD_WIDTH - 160.0)
        .overflow(TextOverflow::Ellipsis { max_lines: 1 })
        .anchor(TextAnchor::LeftTop);
    canvas.draw_text_with_context(text_ctx, data.group_name, ix, y + 96.0, &title_style);

    // 底部三枚元信息胶囊
    let pill_y = y + 162.0;
    let pill_h = 32.0;
    let mut px = ix;

    // 1. 珊瑚红「群聊日报」徽章
    let tag_style = TextStyle::new(14.5, Color::WHITE)
        .weight(FontWeight::Bold)
        .anchor(TextAnchor::Center);
    let tag_w = text_ctx.measure("群聊日报", &tag_style).width + 28.0;
    canvas.fill_rounded_rect(
        Rect::new(px, pill_y, tag_w, pill_h),
        Radius::uniform(16.0),
        Color::rgb(239, 86, 104),
    );
    canvas.draw_text_with_context(
        text_ctx,
        "群聊日报",
        px + tag_w / 2.0,
        pill_y + pill_h / 2.0,
        &tag_style,
    );
    px += tag_w + 10.0;

    // 2. 日期胶囊
    let meta_style = TextStyle::new(14.0, Color::rgb(68, 76, 96))
        .weight(FontWeight::Bold)
        .anchor(TextAnchor::LeftCenter);
    let date_text_w = text_ctx.measure(data.date_label, &meta_style).width;
    let date_w = 14.0 + 15.0 + 6.0 + date_text_w + 14.0;
    canvas.fill_rounded_rect(
        Rect::new(px, pill_y, date_w, pill_h),
        Radius::uniform(16.0),
        Color::rgba(255, 255, 255, 232),
    );
    canvas.paste_svg_tinted(
        &assets.calendar,
        (px + 12.0) as i32,
        (pill_y + 8.5) as i32,
        Color::rgb(82, 108, 232),
    );
    canvas.draw_text_with_context(
        text_ctx,
        data.date_label,
        px + 33.0,
        pill_y + pill_h / 2.0,
        &meta_style,
    );
    px += date_w + 10.0;

    // 3. 时间段胶囊
    let range_text_w = text_ctx.measure(data.time_range_label, &meta_style).width;
    let range_w = 14.0 + 15.0 + 6.0 + range_text_w + 14.0;
    canvas.fill_rounded_rect(
        Rect::new(px, pill_y, range_w, pill_h),
        Radius::uniform(16.0),
        Color::rgba(255, 255, 255, 232),
    );
    canvas.paste_svg_tinted(
        &assets.clock,
        (px + 12.0) as i32,
        (pill_y + 8.5) as i32,
        Color::rgb(26, 158, 122),
    );
    canvas.draw_text_with_context(
        text_ctx,
        data.time_range_label,
        px + 33.0,
        pill_y + pill_h / 2.0,
        &meta_style,
    );
}

fn draw_white_card(canvas: &mut Canvas, y: f32, height: f32) {
    canvas.fill_rounded_rect(
        Rect::new(OUTER_PAD_X, y + 3.0, CARD_WIDTH, height),
        Radius::uniform(CARD_RADIUS),
        CARD_SHADOW,
    );
    let rect = Rect::new(OUTER_PAD_X, y, CARD_WIDTH, height);
    canvas.fill_rounded_rect(rect, Radius::uniform(CARD_RADIUS), Color::WHITE);
    canvas.stroke_rounded_rect(
        rect,
        Radius::uniform(CARD_RADIUS),
        Stroke::new(1.2, CARD_BORDER),
    );
}

fn draw_icon_badge(
    canvas: &mut Canvas,
    icon: &SvgIcon,
    x: f32,
    y: f32,
    size: f32,
    bg: Color,
    fg: Color,
) {
    canvas.fill_rounded_rect(
        Rect::new(x, y, size, size),
        Radius::uniform(size * 0.34),
        bg,
    );
    let icon_x = (x + (size - icon.width() as f32) / 2.0).round() as i32;
    let icon_y = (y + (size - icon.height() as f32) / 2.0).round() as i32;
    canvas.paste_svg_tinted(icon, icon_x, icon_y, fg);
}

fn draw_rank_badge(canvas: &mut Canvas, crown: &SvgIcon, cx: f32, cy: f32, bg: Color, fg: Color) {
    canvas.fill_circle(cx, cy, 14.0, bg);
    let ix = (cx - crown.width() as f32 / 2.0).round() as i32;
    let iy = (cy - crown.height() as f32 / 2.0).round() as i32;
    canvas.paste_svg_tinted(crown, ix, iy, fg);
}

fn draw_fallback_avatar(
    canvas: &mut Canvas,
    text_ctx: &mut TextContext,
    cx: f32,
    cy: f32,
    display_name: &str,
    index: usize,
) {
    let color = AVATAR_FALLBACK_COLORS[index % AVATAR_FALLBACK_COLORS.len()];
    canvas.fill_circle(cx, cy, AVATAR_SIZE as f32 / 2.0, color);
    let initial = display_name
        .chars()
        .find(|ch| !ch.is_whitespace())
        .map(|ch| ch.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_owned());
    let style = TextStyle::new(18.0, Color::WHITE)
        .weight(FontWeight::Bold)
        .anchor(TextAnchor::Center);
    canvas.draw_text_with_context(text_ctx, &initial, cx, cy, &style);
}
