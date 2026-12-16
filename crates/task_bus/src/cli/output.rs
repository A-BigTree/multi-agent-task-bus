//! `tbus` 的输出层：成功结果的两种说法和出错时的统一信封。

use serde_json::{Value, json};

use crate::rpc::RpcError;

/// 一次成功调用的结果：`json` 是给程序的机器读版本（带 `--json` 时输出），
/// `human` 是给人看的一行文字（默认输出）。
pub struct Out {
    pub json: Value,
    pub human: String,
}

/// 打印成功结果：`json` 是 true 就输出单行 JSON，否则输出人看的一行文字。
pub fn print(out: &Out, json_output: bool) {
    if json_output {
        println!("{}", to_json_line(&out.json));
    } else {
        println!("{}", out.human);
    }
}

/// 出错永远走 stderr 的 `{"error":{"kind","message","hint"}}` 信封，退出码由
/// kind 决定。错误没有"人看"的版本，`json_output` 收下但不改变输出形状。
pub fn fail(error: &RpcError, json_output: bool) -> i32 {
    let _ = json_output;
    eprintln!(
        "{}",
        json!({"error": {"kind": error.kind, "message": error.message, "hint": error.hint}})
    );
    error.exit_code()
}

/// 紧凑的单行 JSON；编不出来就兜底成 `null`。
fn to_json_line(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".into())
}
