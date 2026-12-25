//! 菜单数据源、每日在线缓存与确定性选菜算法。

use std::sync::OnceLock;
use std::time::Duration;

use chrono::NaiveDate;
use nuono_plugin::PluginHttpClient;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

/// 内嵌的内置中文菜名词库（源自 HowToCook，MIT 协议）。
const BUILTIN_MENU_JSON: &str = include_str!("../../assets/meal/menu_data.json");

/// 重抽步进取素数，确保与常见菜单长度互质，相邻两次重抽不易重复。
const REROLL_STEP: u64 = 7919;

/// 在线菜单请求超时时间。
const ONLINE_MENU_TIMEOUT: Duration = Duration::from_secs(10);

static BUILTIN_MENU: OnceLock<Vec<String>> = OnceLock::new();

#[derive(Debug, Default)]
struct CachedOnlineMenu {
    day: String,
    url: String,
    items: Vec<String>,
}

/// 在线菜单每日缓存，按日期与地址共同失效。
#[derive(Debug, Default)]
pub struct OnlineMenuCache {
    inner: Mutex<CachedOnlineMenu>,
}

impl OnlineMenuCache {
    /// 创建空缓存实例。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 拉取返回 JSON 字符串数组的在线菜单，同一地址每天最多请求一次。
    pub async fn fetch(&self, http: &PluginHttpClient, url: &str, today: NaiveDate) -> Vec<String> {
        let day = today.format("%Y-%m-%d").to_string();
        {
            let guard = self.inner.lock().await;
            if guard.day == day && guard.url == url {
                return guard.items.clone();
            }
        }

        let items = match request_online_menu(http, url).await {
            Ok(items) => items,
            Err(err) => {
                nuono_plugin::tracing::warn!(
                    error = %err,
                    url = %url,
                    "在线菜单拉取失败，自动回退内置词库"
                );
                Vec::new()
            }
        };

        let mut guard = self.inner.lock().await;
        guard.day = day;
        guard.url = url.to_owned();
        guard.items = items.clone();
        items
    }
}

async fn request_online_menu(http: &PluginHttpClient, url: &str) -> anyhow::Result<Vec<String>> {
    let response = http
        .raw()
        .get(url)
        .timeout(ONLINE_MENU_TIMEOUT)
        .send()
        .await?
        .error_for_status()?;
    let raw: Vec<String> = response.json().await?;
    Ok(raw
        .into_iter()
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect())
}

/// 返回内嵌的 300+ 道内置中文菜名词库。
#[must_use]
pub fn builtin_menu() -> &'static [String] {
    BUILTIN_MENU.get_or_init(|| {
        nuono_plugin::serde_json::from_str::<Vec<String>>(BUILTIN_MENU_JSON)
            .expect("内嵌菜单 JSON 文件必须合法")
            .into_iter()
            .filter(|item| !item.trim().is_empty())
            .collect()
    })
}

/// 确定性选菜算法：同账号、同用户、同一天基础结果固定，重抽按固定素数步进后移。
#[must_use]
pub fn pick_meal_index(
    bot_scope: &str,
    user_id: &str,
    day: &str,
    rerolls: u32,
    menu_len: usize,
) -> usize {
    if menu_len == 0 {
        return 0;
    }
    let seed_raw = format!("what_to_eat:{bot_scope}:{user_id}:{day}");
    let digest = Sha256::digest(seed_raw.as_bytes());
    let seed = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
    let offset = u64::from(seed) + u64::from(rerolls) * REROLL_STEP;
    usize::try_from(offset % (menu_len as u64)).unwrap_or(0)
}

/// 查询经典菜品的预估热量（大卡，仅供参考）；未收录菜品返回 `None`。
#[must_use]
pub fn meal_kcal(meal: &str) -> Option<u32> {
    match meal {
        "兰州拉面" | "肉夹馍" => Some(550),
        "黄焖鸡米饭" | "咖喱饭" | "酸菜鱼" => Some(700),
        "沙县小吃" | "重庆小面" => Some(600),
        "麻辣烫" | "麦当劳" | "牛排" | "铁板烧" => Some(800),
        "螺蛳粉" | "烧腊饭" => Some(750),
        "扬州炒饭" | "便当" | "过桥米线" => Some(650),
        "饺子" | "寿司" => Some(500),
        "包子" => Some(450),
        "肯德基" | "韩式炸鸡" => Some(850),
        "汉堡王" => Some(820),
        "披萨" => Some(900),
        "粥店" => Some(400),
        "沙拉" => Some(350),
        "火锅" => Some(1000),
        "烤肉" => Some(950),
        "肥牛饭" => Some(720),
        _ => None,
    }
}
