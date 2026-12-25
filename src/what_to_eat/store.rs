//! 今日吃什么重抽计数存储，跨天自动清理旧记录。

use chrono::NaiveDate;
use nuono_plugin::db::{Database, PluginSqlValue};
use nuono_plugin::prelude::*;
use tokio::sync::Mutex;

/// 今日吃什么重抽次数数据库访问层。
pub struct MealStore {
    db: Database,
    cleaned_day: Mutex<String>,
}

impl MealStore {
    /// 创建基于宿主数据库的重抽记录存储。
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self {
            db,
            cleaned_day: Mutex::new(String::new()),
        }
    }

    /// 跨天首次访问时删除过期重抽记录。
    async fn ensure_today_cleaned(&self, today: &str) -> NuonoResult<()> {
        let mut guard = self.cleaned_day.lock().await;
        if guard.as_str() == today {
            return Ok(());
        }
        self.db
            .execute(
                "DELETE FROM today_fun_nn_meal_reroll WHERE reroll_date < $1",
                vec![PluginSqlValue::Text(today.to_owned())],
            )
            .await?;
        guard.clear();
        guard.push_str(today);
        Ok(())
    }

    /// 查询某用户今日已重抽次数，无记录时返回 0。
    pub async fn rerolls(
        &self,
        bot_scope: &str,
        user_id: &str,
        today: NaiveDate,
    ) -> NuonoResult<u32> {
        let day = today.format("%Y-%m-%d").to_string();
        self.ensure_today_cleaned(&day).await?;
        let count: Option<i64> = self
            .db
            .query_optional_as(
                "SELECT rerolls FROM today_fun_nn_meal_reroll \
                 WHERE bot_scope = $1 AND user_id = $2 AND reroll_date = $3",
                vec![
                    PluginSqlValue::Text(bot_scope.to_owned()),
                    PluginSqlValue::Text(user_id.to_owned()),
                    PluginSqlValue::Text(day),
                ],
            )
            .await?
            .map(|row: RerollRow| row.rerolls);
        Ok(u32::try_from(count.unwrap_or(0).max(0)).unwrap_or(u32::MAX))
    }

    /// 将某用户今日重抽次数加一并返回更新后的值。
    pub async fn increment_reroll(
        &self,
        bot_scope: &str,
        user_id: &str,
        today: NaiveDate,
    ) -> NuonoResult<u32> {
        let day = today.format("%Y-%m-%d").to_string();
        self.ensure_today_cleaned(&day).await?;
        let tx = self.db.begin().await?;
        tx.execute(
            "INSERT INTO today_fun_nn_meal_reroll (bot_scope, user_id, reroll_date, rerolls) \
             VALUES ($1, $2, $3, 1) \
             ON CONFLICT(bot_scope, user_id, reroll_date) \
             DO UPDATE SET rerolls = today_fun_nn_meal_reroll.rerolls + 1",
            vec![
                PluginSqlValue::Text(bot_scope.to_owned()),
                PluginSqlValue::Text(user_id.to_owned()),
                PluginSqlValue::Text(day.clone()),
            ],
        )
        .await?;
        let row: Option<RerollRow> = tx
            .query_optional_as(
                "SELECT rerolls FROM today_fun_nn_meal_reroll \
                 WHERE bot_scope = $1 AND user_id = $2 AND reroll_date = $3",
                vec![
                    PluginSqlValue::Text(bot_scope.to_owned()),
                    PluginSqlValue::Text(user_id.to_owned()),
                    PluginSqlValue::Text(day),
                ],
            )
            .await?;
        tx.commit().await?;
        let value = row.map_or(1, |item| item.rerolls);
        Ok(u32::try_from(value.max(1)).unwrap_or(u32::MAX))
    }
}

#[derive(Debug, serde::Deserialize)]
struct RerollRow {
    rerolls: i64,
}
