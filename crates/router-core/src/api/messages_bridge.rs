//! Anthropic Messages ↔ OpenAI Responses 跨协议桥接。
//!
//! 当 `/v1/messages` 的入站请求在本机配置里没有可用的 Messages 上游（例如只配置了
//! OpenAI Responses 供应商）时，网关把请求改写成 Responses 形状发给上游，再把
//! 上游的 JSON / SSE 回复翻译回 Anthropic Messages 形状交给客户端。
//!
//! 只翻译客户端可移植的部分：system、用户/助手文本、图片、`tool_use` /
//! `tool_result` 与工具声明。Anthropic 专有的 `thinking` 块（含签名）无法映射到
//! Responses，会被丢弃；因此桥接路由不会携带签名类 affinity（见 `messages.rs`）。
//!
//! 实现按方向拆成三个子模块：
//! - [`request`]：Messages 请求体 → Responses 请求体；
//! - [`response`]：Responses JSON 回复 → Messages 消息（非流式）；
//! - [`stream`]：Responses SSE → Anthropic SSE 翻译器与中继。

mod request;
mod response;
mod stream;

pub use request::messages_to_responses_body;
pub use response::responses_json_to_messages;
pub use stream::{spawn_messages_stream, ResponsesToMessagesStream};
