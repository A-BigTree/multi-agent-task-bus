//! 通知正文：送给实例的每条消息都从这里出，别处不拼字。

/// 新任务的通知：标题和简述就在正文里，全文要它自己来领。
pub fn task(task: &str, title: &str, summary: &str) -> String {
    format!("[bus] 新任务 {task}「{title}」：{summary}。\n运行 bus task next 领取全文。")
}

/// 新附注的通知：指它去看附注。
pub fn note(task: &str) -> String {
    format!("[bus] {task} 有新附注。运行 bus task notes {task} 查看。")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_task_notice_says_what_the_task_is_and_how_to_claim_it() {
        assert_eq!(
            task("j1", "写接口", "给订单模块补齐增删改查的 REST 接口"),
            "[bus] 新任务 j1「写接口」：给订单模块补齐增删改查的 REST 接口。\n运行 bus task next 领取全文。"
        );
    }

    #[test]
    fn the_note_notice_points_at_the_notes_command() {
        assert_eq!(
            note("j1"),
            "[bus] j1 有新附注。运行 bus task notes j1 查看。"
        );
    }
}
