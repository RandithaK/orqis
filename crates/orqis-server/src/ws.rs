use crate::security::{header_str, origin_allowed};
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use orqis_core::assistant::{
    is_valid_extension_origin, AudioOutgoingFrame, BrowserSocketFrame,
};
use orqis_core::engine::Engine;
use orqis_core::events::EventBus;
use orqis_protocol::{
    AudioClientControl, AudioClientHello, AudioServerReady, BrowserClientHello,
    BrowserRpcResponse, BrowserServerConnected,
};
use std::sync::Arc;
use std::time::Duration;

const AUTH_TIMEOUT: Duration = Duration::from_secs(10);

async fn close_with_1008(mut socket: WebSocket, reason: impl Into<String>) {
    let reason_str = reason.into();
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code: 1008,
            reason: Utf8Bytes::from(reason_str),
        })))
        .await;
    let _ = socket.close().await;
}

pub async fn ws_events(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(eng): State<Arc<Engine>>,
) -> Response {
    let origin = header_str(&headers, "origin").map(str::to_string);
    ws.on_upgrade(move |socket| handle_events_socket(socket, origin, eng))
}

async fn handle_events_socket(mut socket: WebSocket, origin: Option<String>, eng: Arc<Engine>) {
    if !origin_allowed(origin.as_deref()) {
        close_with_1008(socket, "Origin not allowed").await;
        return;
    }

    let sub = eng.bus.subscribe();
    let hello = EventBus::hello_event(
        &eng.version,
        eng.monitor.system_info(),
        eng.monitor.history(),
    );
    if let Ok(json) = serde_json::to_string(&hello) {
        if socket.send(Message::text(json)).await.is_err() {
            return;
        }
    }

    loop {
        tokio::select! {
            ev_opt = sub.recv() => {
                let Some(ev) = ev_opt else {
                    break;
                };
                if let Ok(json) = serde_json::to_string(&ev) {
                    if socket.send(Message::text(json)).await.is_err() {
                        break;
                    }
                }
            }
            msg_opt = socket.recv() => {
                match msg_opt {
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

pub async fn ws_assistant_audio(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(eng): State<Arc<Engine>>,
) -> Response {
    let origin = header_str(&headers, "origin").map(str::to_string);
    ws.on_upgrade(move |socket| handle_audio_socket(socket, origin, eng))
}

async fn handle_audio_socket(mut socket: WebSocket, origin: Option<String>, eng: Arc<Engine>) {
    if !origin_allowed(origin.as_deref()) {
        close_with_1008(socket, "Origin not allowed").await;
        return;
    }

    let first_msg = tokio::time::timeout(AUTH_TIMEOUT, socket.recv()).await;
    let hello: AudioClientHello = match first_msg {
        Ok(Some(Ok(Message::Text(txt)))) => match serde_json::from_str(txt.as_str()) {
            Ok(h) => h,
            Err(_) => {
                close_with_1008(socket, "Invalid audio auth frame").await;
                return;
            }
        },
        _ => {
            close_with_1008(socket, "Missing audio auth frame").await;
            return;
        }
    };

    let mut conn = match eng.assistant.authenticate_audio(hello).await {
        Ok(c) => c,
        Err(()) => {
            close_with_1008(socket, "Unauthorized audio session").await;
            return;
        }
    };

    let ready = AudioServerReady::new(&conn.session_id);
    if let Ok(json) = serde_json::to_string(&ready) {
        if socket.send(Message::text(json)).await.is_err() {
            conn.mark_detached();
            eng.assistant.detach_audio(conn.conn_id).await;
            return;
        }
    }

    loop {
        tokio::select! {
            out_opt = conn.rx.recv() => {
                match out_opt {
                    Some(AudioOutgoingFrame::Text(txt)) => {
                        if socket.send(Message::text(txt)).await.is_err() {
                            break;
                        }
                    }
                    Some(AudioOutgoingFrame::Close(code, reason)) => {
                        let _ = socket
                            .send(Message::Close(Some(CloseFrame {
                                code,
                                reason: Utf8Bytes::from(reason),
                            })))
                            .await;
                        break;
                    }
                    None => break,
                }
            }
            msg_opt = socket.recv() => {
                match msg_opt {
                    Some(Ok(Message::Binary(data))) => {
                        if eng.assistant.handle_audio_binary(&data).await.is_err() {
                            close_with_1008(socket, "Invalid audio frame").await;
                            break;
                        }
                    }
                    Some(Ok(Message::Text(txt))) => {
                        if let Ok(ctrl) = serde_json::from_str::<AudioClientControl>(txt.as_str()) {
                            eng.assistant.handle_audio_text(ctrl).await;
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
        }
    }

    conn.mark_detached();
    eng.assistant.detach_audio(conn.conn_id).await;
}

pub async fn ws_assistant_browser(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(eng): State<Arc<Engine>>,
) -> Response {
    let origin = header_str(&headers, "origin").map(str::to_string);
    ws.on_upgrade(move |socket| handle_browser_socket(socket, origin, eng))
}

async fn handle_browser_socket(mut socket: WebSocket, origin: Option<String>, eng: Arc<Engine>) {
    if !is_valid_extension_origin(origin.as_deref()) {
        close_with_1008(socket, "Invalid extension origin").await;
        return;
    }

    let first_msg = tokio::time::timeout(AUTH_TIMEOUT, socket.recv()).await;
    let hello: BrowserClientHello = match first_msg {
        Ok(Some(Ok(Message::Text(txt)))) => match serde_json::from_str(txt.as_str()) {
            Ok(h) => h,
            Err(_) => {
                close_with_1008(socket, "Pairing expired or invalid").await;
                return;
            }
        },
        _ => {
            close_with_1008(socket, "Pairing expired or invalid").await;
            return;
        }
    };

    let mut conn = match eng.assistant.browser.authenticate(origin.as_deref(), hello) {
        Ok(c) => c,
        Err(reason) => {
            close_with_1008(socket, reason).await;
            return;
        }
    };

    let connected = BrowserServerConnected::new(&conn.token);
    if let Ok(json) = serde_json::to_string(&connected) {
        if socket.send(Message::text(json)).await.is_err() {
            return;
        }
    }

    loop {
        tokio::select! {
            out_opt = conn.rx.recv() => {
                match out_opt {
                    Some(BrowserSocketFrame::Text(txt)) => {
                        if socket.send(Message::text(txt)).await.is_err() {
                            break;
                        }
                    }
                    Some(BrowserSocketFrame::Close(code, reason)) => {
                        let _ = socket
                            .send(Message::Close(Some(CloseFrame {
                                code,
                                reason: Utf8Bytes::from(reason),
                            })))
                            .await;
                        break;
                    }
                    None => break,
                }
            }
            msg_opt = socket.recv() => {
                match msg_opt {
                    Some(Ok(Message::Text(txt))) => {
                        if let Ok(resp) = serde_json::from_str::<BrowserRpcResponse>(txt.as_str()) {
                            eng.assistant.browser.handle_response(resp);
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}
