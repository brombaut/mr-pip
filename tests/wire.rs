//! #149: one crew over both protocols. Mr. Pip on Anthropic Messages hands
//! work to Socks, who stays on the crew's Responses.
use mr_pip::{
    agent::{Agent, Role, Wire, register_delegate},
    api::{AnthropicClient, Api},
    responses::ResponsesClient,
    tools::{Cancellation, ToolContext, ToolRegistry},
};
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, Request as Received, ResponseTemplate,
    matchers::{method, path},
};

fn messages_reply(content: Value, stop: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "id": "msg", "type": "message", "role": "assistant", "model": "claude-pip",
        "content": content, "stop_reason": stop,
        "usage": {"input_tokens": 1, "output_tokens": 1}
    }))
}

#[tokio::test]
async fn pip_over_messages_delegates_to_socks_over_responses() {
    let server = MockServer::start().await;
    // Mr. Pip: first a delegation, then (once the result is in) his answer.
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(|request: &Received| !String::from_utf8_lossy(&request.body).contains("tool_result"))
        .respond_with(messages_reply(
            json!([{"type": "tool_use", "id": "toolu_1", "name": "delegate",
                "input": {"agent": "socks", "goal": "g", "context": "c", "done": "d", "report": "r"}}]),
            "tool_use",
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(|request: &Received| String::from_utf8_lossy(&request.body).contains("tool_result"))
        .respond_with(messages_reply(
            json!([{"type": "text", "text": "all done"}]),
            "end_turn",
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "resp", "object": "response", "model": "socks-model", "status": "completed",
            "output": [{"type": "message", "id": "msg_s", "role": "assistant", "status": "completed",
                "content": [{"type": "output_text", "text": "found it"}]}],
            "usage": {"input_tokens": 1, "output_tokens": 1}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let base = format!("{}/v1", server.uri());
    let wire = Wire {
        responses: ResponsesClient::new("key", &base).unwrap(),
        anthropic: AnthropicClient::new("key", &base).unwrap(),
        default: Api::Responses,
    };
    let mut registry = ToolRegistry::default();
    register_delegate(&mut registry).unwrap();
    let context = ToolContext {
        workspace: "/unused".into(),
        confirmation: None,
        cancellation: Cancellation::default(),
    };
    let mut agent = Agent::with_tools(wire, "claude-pip", 256, registry, context).unwrap();
    agent.set_api(Some(Api::Anthropic));
    agent.set_crew(vec![Role {
        name: "socks",
        instructions: "socks rules".into(),
        model: Some("socks-model".into()),
        api: None,
        registry: None,
        custom: None,
    }]);
    let reply = agent.send_message("go").await.unwrap();
    assert_eq!(reply.output[0]["content"][0]["text"], "all done");
    let result = agent.history()[2]["output"].as_str().unwrap();
    assert!(result.contains("found it"), "{result}");
    // Socks' request went over Responses with its own model.
    let requests = server.received_requests().await.unwrap();
    let socks: Value = requests
        .iter()
        .find(|request| request.url.path() == "/v1/responses")
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .unwrap();
    assert_eq!(socks["model"], "socks-model");
}
