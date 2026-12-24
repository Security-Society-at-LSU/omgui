use super::*;

#[tokio::test]
async fn only_a_marked_user_message_of_an_agent_request_gets_its_tool_call() {
    let provider = ScriptedProvider::start("test").await.unwrap();
    let client = reqwest::Client::builder().tls_backend_preconfigured(omgui_tls::client_config().unwrap()).no_proxy().build().unwrap();
    let url = format!("{}/chat/completions", provider.base_url());
    assert_eq!(client.get(&url).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert_eq!(client.get(&url).bearer_auth("test").send().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(client.post(&url).bearer_auth("wrong").body("bad").send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    let post = || client.post(&url).bearer_auth("test");
    assert_eq!(post().body("bad").send().await.unwrap().status(), StatusCode::BAD_REQUEST);
    let args: Map<String, Value> = [("input".to_owned(), json!("[a.txt#B6C1]\n+BETA\n"))].into_iter().collect();
    let marked = json!([{"type": "text", "text": "<system-reminder/>"}, {"type": "text", "text": call_prompt("c7", "edit", args.clone())}]);
    let tools = json!([{"type": "function", "function": {"name": "edit"}}]);
    for (tools, last, call) in [
        (tools.clone(), json!({"role": "user", "content": marked}), true),
        (tools.clone(), json!({"role": "tool", "tool_call_id": "c7", "content": "ok"}), false),
        (tools, json!({"role": "user", "content": "please edit a.txt"}), false),
        (Value::Null, json!({"role": "user", "content": call_prompt("c1", "edit", Map::new())}), false),
    ] {
        let mut request = json!({"model": "scripted", "messages": [{"role": "system", "content": "p"}, last]});
        if !tools.is_null() {
            request["tools"] = tools;
        }
        let mut body = serde_json::to_vec(&request).unwrap();
        if call { body.resize((2 << 20) + 1, b' '); }
        let response = post().body(body).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[CONTENT_TYPE], "text/event-stream");
        assert_eq!(response.headers()[CACHE_CONTROL], "no-cache");
        let stream = response.bytes().await.unwrap();
        let text = std::str::from_utf8(&stream).unwrap();
        assert!(text.ends_with("data: [DONE]\n\n"));
        let events: Vec<Value> = text.split("\n\n").filter_map(|e| serde_json::from_str(e.strip_prefix("data: ")?).ok()).collect();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["id"], "omgui-omp-bridge");
        assert_eq!(events[1]["choices"][0]["delta"], json!({}));
        let delta = &events[0]["choices"][0]["delta"];
        if call {
            let sent = &delta["tool_calls"][0];
            assert_eq!((&sent["id"], &sent["function"]["name"]), (&json!("c7"), &json!("edit")));
            assert_eq!(serde_json::from_str::<Map<String, Value>>(sent["function"]["arguments"].as_str().unwrap()).unwrap(), args);
            assert_eq!(events[1]["choices"][0]["finish_reason"], "tool_calls");
        } else {
            assert_eq!(events[1]["choices"][0]["finish_reason"], "stop");
            assert_eq!((delta.get("tool_calls"), &delta["content"]), (None, &json!(DONE_TEXT)));
        }
    }
}
