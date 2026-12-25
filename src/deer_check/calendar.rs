//! 鹿打卡月度日历图纯 Rust 渲染器，基于 `nuono-canvas`，全部字体与图标随二进制内嵌。

use std::collections::BTreeMap;
use std::sync::OnceLock;

use anyhow::{Context, Result};
use chrono::{Datelike, NaiveDate};
use nuono_canvas::{
    Canvas, Color, FitMode, FontBook, Image, Rect, ResizeFilter, SvgIcon, TextAnchor, TextStyle,
};
use nuono_plugin::help::brand::NUONO_BRAND_WORDMARK_SVG;

const FONT_BYTES: &[u8] = include_bytes!("../../assets/deer/font.ttf");
const DEER_ICON_BYTES: &[u8] = include_bytes!("../../assets/deer/milu.webp");
const CHECK_MARK_BYTES: &[u8] = include_bytes!("../../assets/deer/right.png");

const CANVAS_WIDTH: u32 = 700;
const MIN_CANVAS_HEIGHT: u32 = 590;
const GRID_TOP: u32 = 120;
const CELL_HEIGHT: u32 = 75;
const FOOTER_MARGIN: u32 = 86;
const DEER_WATERMARK_SIZE: u32 = 60;
const CHECK_MARK_SIZE: u32 = 40;

const BG_COLOR: Color = Color::rgb(255, 255, 255);
const HEADER_COLOR: Color = Color::rgb(50, 50, 50);
const WEEKDAY_COLOR: Color = Color::rgb(100, 100, 100);
const DAY_COLOR: Color = Color::rgb(80, 80, 80);
const TODAY_BG_COLOR: Color = Color::rgb(240, 240, 255);
const DEER_COUNT_COLOR: Color = Color::rgb(139, 69, 19);

const WEEKDAYS: [&str; 7] = ["一", "二", "三", "四", "五", "六", "日"];

struct CalendarAssets {
    fonts: FontBook,
    deer_watermark: Image,
    check_mark: Image,
    wordmark: SvgIcon,
}

static CALENDAR_ASSETS: OnceLock<CalendarAssets> = OnceLock::new();

fn calendar_assets() -> Result<&'static CalendarAssets> {
    if let Some(assets) = CALENDAR_ASSETS.get() {
        return Ok(assets);
    }

    let mut fonts = FontBook::new();
    fonts.load_bytes(FONT_BYTES);

    // 将背景鹿图标缩放后调至 20% 不透明度，作为每日格子的浅色水印。
    let deer_watermark = Image::decode(DEER_ICON_BYTES)
        .context("解码内嵌鹿图标失败")?
        .resize_fit(
            DEER_WATERMARK_SIZE,
            DEER_WATERMARK_SIZE,
            FitMode::Fill,
            ResizeFilter::Lanczos3,
        )
        .context("缩放内嵌鹿图标失败")?
        .with_opacity(0.20);

    let check_mark = Image::decode(CHECK_MARK_BYTES)
        .context("解码内嵌打卡对勾图标失败")?
        .resize_fit(
            CHECK_MARK_SIZE,
            CHECK_MARK_SIZE,
            FitMode::Fill,
            ResizeFilter::Lanczos3,
        )
        .context("缩放内嵌打卡对勾图标失败")?;
    let wordmark =
        SvgIcon::from_bytes(NUONO_BRAND_WORDMARK_SVG, 78, 15).context("加载 Nuono 页脚字标失败")?;

    Ok(CALENDAR_ASSETS.get_or_init(|| CalendarAssets {
        fonts,
        deer_watermark,
        check_mark,
        wordmark,
    }))
}

/// 返回指定年月的总天数。
#[must_use]
pub fn days_in_month(year: i32, month: u32) -> u32 {
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
        return 0;
    };
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let Some(next_first) = NaiveDate::from_ymd_opt(next_year, next_month, 1) else {
        return 0;
    };
    u32::try_from((next_first - first).num_days()).unwrap_or(0)
}

/// 绘制指定月份的鹿打卡日历图。
///
/// `checkin_data` 为「日号 -> 当日打卡次数」映射；`today` 用于高亮当天格子。
pub fn render_deer_calendar(
    year: i32,
    month: u32,
    user_name: &str,
    checkin_data: &BTreeMap<u32, u32>,
    today: NaiveDate,
) -> Result<Image> {
    let assets = calendar_assets()?;
    let total_days = days_in_month(year, month);
    let first_day = NaiveDate::from_ymd_opt(year, month, 1).context("日历年份或月份无效")?;
    let leading_empty = first_day.weekday().num_days_from_monday();
    let total_weeks = (leading_empty + total_days).div_ceil(7);
    let canvas_height = MIN_CANVAS_HEIGHT.max(GRID_TOP + total_weeks * CELL_HEIGHT + FOOTER_MARGIN);

    let mut canvas =
        Canvas::new(CANVAS_WIDTH, canvas_height, BG_COLOR).context("创建鹿日历画布失败")?;

    let header_text = format!("{year}年{month}月 - {user_name}的鹿日历");
    let header_style = TextStyle::new(32.0, HEADER_COLOR).anchor(TextAnchor::CenterTop);
    canvas.draw_text(
        &assets.fonts,
        &header_text,
        CANVAS_WIDTH as f32 / 2.0,
        20.0,
        &header_style,
    );

    let cell_width = CANVAS_WIDTH as f32 / 7.0;
    let weekday_style = TextStyle::new(18.0, WEEKDAY_COLOR).anchor(TextAnchor::Center);
    for (col, weekday) in WEEKDAYS.iter().enumerate() {
        let cx = (col as f32) * cell_width + cell_width / 2.0;
        canvas.draw_text(&assets.fonts, weekday, cx, 90.0, &weekday_style);
    }

    let today_day = if today.year() == year && today.month() == month {
        Some(today.day())
    } else {
        None
    };

    let day_style = TextStyle::new(20.0, DAY_COLOR).anchor(TextAnchor::RightTop);
    let count_style = TextStyle::new(16.0, DEER_COUNT_COLOR).anchor(TextAnchor::RightBottom);

    for day_num in 1..=total_days {
        let slot = leading_empty + day_num - 1;
        let row = slot / 7;
        let col = slot % 7;
        let x_start = (col as f32) * cell_width;
        let y_start = GRID_TOP + row * CELL_HEIGHT;

        if today_day == Some(day_num) {
            canvas.fill_rect(
                Rect::new(x_start, y_start as f32, cell_width, CELL_HEIGHT as f32),
                TODAY_BG_COLOR,
            );
        }

        let deer_x = (x_start + (cell_width - DEER_WATERMARK_SIZE as f32) / 2.0) as i32 - 10;
        let deer_y = y_start as i32 + ((CELL_HEIGHT - DEER_WATERMARK_SIZE) / 2) as i32;
        canvas.paste(&assets.deer_watermark, deer_x, deer_y);

        canvas.draw_text(
            &assets.fonts,
            &day_num.to_string(),
            x_start + cell_width - 10.0,
            (y_start + 5) as f32,
            &day_style,
        );

        if let Some(&count) = checkin_data.get(&day_num) {
            let check_x = (x_start + (cell_width - CHECK_MARK_SIZE as f32) / 2.0) as i32;
            let check_y = y_start as i32 + ((CELL_HEIGHT - CHECK_MARK_SIZE) / 2) as i32;
            canvas.paste(&assets.check_mark, check_x, check_y);

            let count_text = format!("x{count}");
            canvas.draw_text(
                &assets.fonts,
                &count_text,
                x_start + cell_width - 8.0,
                (y_start + CELL_HEIGHT - 5) as f32,
                &count_style,
            );
        }
    }

    let total_checked_days = checkin_data.len();
    let total_deer: u64 = checkin_data.values().map(|&v| u64::from(v)).sum();
    let summary_text = format!("本月总结：累计鹿了 {total_checked_days} 天，共鹿 {total_deer} 次");
    let summary_style = TextStyle::new(18.0, HEADER_COLOR).anchor(TextAnchor::Center);
    canvas.draw_text(
        &assets.fonts,
        &summary_text,
        CANVAS_WIDTH as f32 / 2.0,
        (canvas_height - 54) as f32,
        &summary_style,
    );

    // 页脚居中绘制 Nuono 品牌字标
    let wm_x = ((CANVAS_WIDTH - assets.wordmark.width()) / 2) as i32;
    let wm_y = canvas_height as i32 - 28;
    canvas.paste_svg_tinted(&assets.wordmark, wm_x, wm_y, Color::rgb(176, 176, 176));

    Ok(canvas.into_image())
}
