//! 鹿打卡数据库存储，按机器人与用户隔离并按月自动清理历史数据。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use nuono_plugin::db::{Database, PluginSqlValue};
use nuono_plugin::prelude::*;
use serde::Deserialize;
use tokio::sync::Mutex;

const CLEANUP_META_KEY: &str = "last_cleanup_month";

#[derive(Debug, Deserialize)]
struct CheckinRow {
    checkin_date: String,
    deer_count: i64,
}

#[derive(Debug, Deserialize)]
struct MetaValueRow {
    value: String,
}

/// 鹿打卡数据库访问层。
pub struct DeerStore {
    db: Database,
    cleaned_month: Mutex<String>,
}

impl DeerStore {
    /// 创建基于宿主数据库的鹿打卡存储。
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self {
            db,
            cleaned_month: Mutex::new(String::new()),
        }
    }

    /// 进入新月份时清理上月及更早数据，借助元数据表避免重启后重复扫描。
    pub async fn ensure_month_cleaned(&self, today: NaiveDate) -> NuonoResult<()> {
        let current_month = today.format("%Y-%m").to_string();
        let mut guard = self.cleaned_month.lock().await;
        if guard.as_str() == current_month {
            return Ok(());
        }

        let saved: Option<MetaValueRow> = self
            .db
            .query_optional_as(
                "SELECT value FROM today_fun_nn_deer_meta WHERE key = $1",
                vec![PluginSqlValue::Text(CLEANUP_META_KEY.to_owned())],
            )
            .await?;

        if saved.as_ref().is_some_and(|row| row.value == current_month) {
            guard.clear();
            guard.push_str(&current_month);
            return Ok(());
        }

        let month_start = format!("{current_month}-01");
        let tx = self.db.begin().await?;
        tx.execute(
            "DELETE FROM today_fun_nn_deer_checkin WHERE checkin_date < $1",
            vec![PluginSqlValue::Text(month_start)],
        )
        .await?;
        tx.execute(
            "INSERT INTO today_fun_nn_deer_meta (key, value) VALUES ($1, $2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            vec![
                PluginSqlValue::Text(CLEANUP_META_KEY.to_owned()),
                PluginSqlValue::Text(current_month.clone()),
            ],
        )
        .await?;
        tx.commit().await?;

        nuono_plugin::tracing::info!(month = %current_month, "鹿打卡月度清理完成");
        guard.clear();
        guard.push_str(&current_month);
        Ok(())
    }

    /// 累加写入某天打卡次数（打卡与补签共用）。
    pub async fn add_checkin(
        &self,
        bot_scope: &str,
        user_id: &str,
        checkin_date: NaiveDate,
        deer_count: u32,
        today: NaiveDate,
    ) -> NuonoResult<()> {
        self.ensure_month_cleaned(today).await?;
        let day = checkin_date.format("%Y-%m-%d").to_string();
        self.db
            .execute(
                "INSERT INTO today_fun_nn_deer_checkin (bot_scope, user_id, checkin_date, deer_count) \
                 VALUES ($1, $2, $3, $4) \
                 ON CONFLICT(bot_scope, user_id, checkin_date) \
                 DO UPDATE SET deer_count = today_fun_nn_deer_checkin.deer_count + excluded.deer_count",
                vec![
                    PluginSqlValue::Text(bot_scope.to_owned()),
                    PluginSqlValue::Text(user_id.to_owned()),
                    PluginSqlValue::Text(day),
                    PluginSqlValue::Integer(i64::from(deer_count)),
                ],
            )
            .await?;
        Ok(())
    }

    /// 查询指定月份的打卡记录，返回按日期升序排列的「日号 -> 当日次数」映射。
    pub async fn month_records(
        &self,
        bot_scope: &str,
        user_id: &str,
        year: i32,
        month: u32,
        today: NaiveDate,
    ) -> NuonoResult<BTreeMap<u32, u32>> {
        self.ensure_month_cleaned(today).await?;
        let month_start = format!("{year:04}-{month:02}-01");
        let (next_year, next_month) = if month == 12 {
            (year + 1, 1)
        } else {
            (year, month + 1)
        };
        let month_end = format!("{next_year:04}-{next_month:02}-01");

        let rows: Vec<CheckinRow> = self
            .db
            .query_as(
                "SELECT checkin_date, deer_count FROM today_fun_nn_deer_checkin \
                 WHERE bot_scope = $1 AND user_id = $2 \
                   AND checkin_date >= $3 AND checkin_date < $4 \
                 ORDER BY checkin_date ASC",
                vec![
                    PluginSqlValue::Text(bot_scope.to_owned()),
                    PluginSqlValue::Text(user_id.to_owned()),
                    PluginSqlValue::Text(month_start),
                    PluginSqlValue::Text(month_end),
                ],
            )
            .await?;

        let mut records = BTreeMap::new();
        for row in rows {
            if let Some(day_str) = row.checkin_date.split('-').nth(2)
                && let Ok(day_num) = day_str.parse::<u32>()
            {
                let count = u32::try_from(row.deer_count.max(0)).unwrap_or(u32::MAX);
                records.insert(day_num, count);
            }
        }
        Ok(records)
    }
}
