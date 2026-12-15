//! 通知正文：送给实例的每条消息都从这里出，别处不拼字。

/// 新任务的通知：标题和简述就在正文里，全文要它自己来领。
pub fn task(task: &str, title: &str, summary: &str) -> String {
    format!("[tbus] 新任务 {task}「{title}」：{summary}。\n运行 tbus task next 领取全文。")
}

/// 新附注的通知：指它去看附注。
pub fn note(task: &str) -> String {
    format!("[tbus] {task} 有新附注。运行 tbus task notes {task} 查看。")
}

/// 任务结束的通知：请上级来取结果。
pub fn result(task: &str, title: &str, state: crate::model::TaskState) -> String {
    format!(
        "[tbus] {task}「{title}」{}，运行 tbus task get {task} 取结果。",
        state.label()
    )
}

/// 长时间没有上报的提醒：请上级看一眼，或者停掉执行方。
pub fn silent(task: &str, title: &str, minutes: i64, holder: &str) -> String {
    format!(
        "[tbus] {task}「{title}」已经 {minutes} 分钟没有上报，运行 tbus task get {task} 查看{}。",
        if holder.is_empty() {
            String::new()
        } else {
            format!("，或 tbus agent stop {holder} 停掉它")
        }
    )
}

/// 调度模式下执行方上报的通知：请调度 Agent 去读附注。
pub fn report(task: &str) -> String {
    format!("[tbus] {task} 有新的上报，运行 tbus task notes {task} 查看。")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_task_notice_says_what_the_task_is_and_how_to_claim_it() {
        assert_eq!(
            task("j1", "写接口", "给订单模块补齐增删改查的 REST 接口"),
            "[tbus] 新任务 j1「写接口」：给订单模块补齐增删改查的 REST 接口。\n运行 tbus task next 领取全文。"
        );
    }

    #[test]
    fn the_three_pushes_name_the_next_command() {
        assert_eq!(
            result("j5", "写接口", crate::model::TaskState::Done),
            "[tbus] j5「写接口」完成，运行 tbus task get j5 取结果。"
        );
        assert_eq!(
            silent("j6", "写测试", 30, "r3"),
            "[tbus] j6「写测试」已经 30 分钟没有上报，运行 tbus task get j6 查看，或 tbus agent stop r3 停掉它。"
        );
        assert_eq!(
            report("j2"),
            "[tbus] j2 有新的上报，运行 tbus task notes j2 查看。"
        );
    }

    #[test]
    fn the_note_notice_points_at_the_notes_command() {
        assert_eq!(
            note("j1"),
            "[tbus] j1 有新附注。运行 tbus task notes j1 查看。"
        );
    }
}
