use super::frame::handle_client_frame;
use super::*;
use futures_util::Sink;
use ryframe_application::AuthService;
use ryframe_kernel::AppResult;

/// 收发任务共享握手消费的身份，不缓存校验结果，也不再使用票据原文。
struct SocketSession {
    ticket: WebSocketTicket,
    auth: Arc<AuthService>,
}

impl SocketSession {
    async fn validate(&self) -> AppResult<()> {
        self.auth
            .validate_websocket_session(
                &self.ticket.tenant_id,
                self.ticket.user_id,
                &self.ticket.session_id,
                self.ticket.user_authorization_version,
                self.ticket.tenant_session_version,
            )
            .await
    }
}

/// 申请一次性 WebSocket 票据后的 HTTP 响应。
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct WebSocketTicketResponse {
    pub ticket: String,
    pub expires_in: u64,
}

/// WebSocket 升级查询参数；原始票据只会在此处使用，日志不会记录查询字符串。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebSocketQuery {
    pub ticket: String,
}

/// 执行 Origin 校验、消费一次性票据并升级为消息连接。
pub async fn upgrade(
    State(state): State<AppState>,
    ws: WebSocketUpgrade,
    Query(query): Query<WebSocketQuery>,
    headers: HeaderMap,
) -> HttpResult<impl IntoResponse> {
    validate_websocket_origin(&state, &headers)?;
    let ticket = match state
        .services
        .identity
        .websocket_ticket
        .consume(&query.ticket)
        .await
    {
        Ok(ticket) => {
            crate::metrics::record_ws_ticket("consumed");
            ticket
        }
        Err(error) => {
            let result = if matches!(error, AppError::ServiceUnavailable(_)) {
                "backend_error"
            } else {
                "rejected"
            };
            crate::metrics::record_ws_ticket(result);
            return Err(error.into());
        }
    };
    if !state
        .settings
        .multi_tenancy
        .allows_tenant(&ticket.tenant_id)
    {
        return Err(
            AppError::Authentication("WebSocket 票据租户不适用于当前运行模式".into()).into(),
        );
    }
    let session = Arc::new(SocketSession {
        ticket,
        auth: state.services.identity.auth.clone(),
    });
    session.validate().await?;
    let hub = state.message_hub.clone();
    let service = state.services.operations.message.clone();
    Ok(ws.on_upgrade(move |socket| handle_socket(socket, hub, service, session)))
}

/// 在出队后才核验文本帧，避免已撤权的连接继续接收积压消息。关闭帧仍正常发送。
async fn send_and_continue(
    sender: &mut (impl Sink<Message> + Unpin),
    message: Message,
    validate: impl Future<Output = AppResult<()>>,
) -> bool {
    if matches!(&message, Message::Text(_))
        && let Err(error) = validate.await
    {
        tracing::debug!(code = %error.error_code(), "发送前 WebSocket 会话核验失败，关闭连接");
        return false;
    }
    let should_close = matches!(&message, Message::Close(_));
    sender.send(message).await.is_ok() && !should_close
}

async fn handle_socket(
    socket: WebSocket,
    hub: Arc<MessageHub>,
    service: Arc<MessageService>,
    session: Arc<SocketSession>,
) {
    let (outbound, mut outbound_receiver) = mpsc::channel(hub.config.outbound_buffer);
    let (shutdown_sender, mut shutdown_receiver) = watch::channel(false);
    let (mut socket_sender, mut socket_receiver) = socket.split();
    let Some(connection_id) =
        hub.try_register(&session.ticket, outbound.clone(), shutdown_sender.clone())
    else {
        crate::metrics::record_message_delivery("connection_limit");
        let _ = socket_sender
            .send(Message::Close(Some(CloseFrame {
                code: 1008,
                reason: "当前用户的 WebSocket 连接数已达上限".into(),
            })))
            .await;
        return;
    };

    if !hub.initialize_connection(&connection_id, &session.ticket) {
        hub.unregister(&connection_id);
        return;
    }

    let send_session = session.clone();
    let mut send_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = shutdown_receiver.changed() => {
                    let should_close = changed.is_ok() && *shutdown_receiver.borrow();
                    if should_close {
                        let _ = socket_sender.send(Message::Close(Some(CloseFrame {
                            code: 1013,
                            reason: "客户端消费速度过慢".into(),
                        }))).await;
                        break;
                    }
                }
                message = outbound_receiver.recv() => match message {
                    Some(message) => {
                        if !send_and_continue(&mut socket_sender, message, send_session.validate()).await {
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
    });

    let outbound_for_receive = outbound.clone();
    let localizer_for_receive = hub.localizer.clone();
    let locale_for_receive = Locale::parse(&session.ticket.locale).unwrap_or(Locale::DEFAULT);
    let mut receive_task = tokio::spawn(async move {
        loop {
            match socket_receiver.next().await {
                Some(Ok(Message::Text(text))) => {
                    if let Err(error) = handle_client_frame(
                        &session.ticket,
                        &localizer_for_receive,
                        locale_for_receive,
                        &outbound_for_receive,
                        text.as_str(),
                        session.validate(),
                        async |tenant, user, ids| {
                            service.acknowledge_for_identity(tenant, user, ids).await
                        },
                    )
                    .await
                    {
                        tracing::debug!(code = %error.error_code(), "确认送达前 WebSocket 会话核验失败，关闭连接");
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | None => break,
                Some(Ok(Message::Ping(_)))
                | Some(Ok(Message::Pong(_)))
                | Some(Ok(Message::Binary(_))) => {}
                Some(Err(error)) => {
                    tracing::debug!(%error, "消息 WebSocket 接收失败");
                    break;
                }
            }
        }
    });

    let send_abort = send_task.abort_handle();
    let receive_abort = receive_task.abort_handle();
    tokio::select! {
        _ = &mut send_task => receive_abort.abort(),
        _ = &mut receive_task => send_abort.abort(),
    }
    hub.unregister(&connection_id);
    tracing::debug!(connection_id, "消息 WebSocket 连接已关闭");
}

fn validate_websocket_origin(state: &AppState, headers: &HeaderMap) -> HttpResult<()> {
    match headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
    {
        Some(origin)
            if state
                .settings
                .cors
                .allow_origins
                .iter()
                .any(|allowed| allowed == origin) =>
        {
            Ok(())
        }
        Some(_) => Err(AppError::Authorization("WebSocket Origin 未获允许".into()).into()),
        None if state.settings.production => {
            Err(AppError::Authorization("生产环境的 WebSocket 请求必须携带 Origin".into()).into())
        }
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, future::ready};

    fn run(future: impl Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future);
    }

    fn frame_inputs() -> (WebSocketTicket, Localizer) {
        let ticket = WebSocketTicket {
            tenant_id: "tenant-a".into(),
            user_id: 41,
            session_id: "session-a".into(),
            user_authorization_version: 3,
            tenant_session_version: 5,
            locale: "zh-CN".into(),
        };
        let localizer = Localizer::from_resources(
            Locale::ALL
                .into_iter()
                .map(|locale| (locale, Default::default()))
                .collect(),
        )
        .unwrap();
        (ticket, localizer)
    }

    #[test]
    fn queued_text_rechecks_session_before_send_but_close_still_passes() {
        run(async {
            let mut sent = Vec::new();
            let mut sender = futures_util::sink::unfold((), |(), message| {
                sent.push(message);
                ready(Ok::<_, ()>(()))
            });
            let (outbound, mut queued) = mpsc::channel(3);
            for frame in ["hello", "message", "tenant_context_changed"] {
                outbound.try_send(Message::Text(frame.into())).unwrap();
            }
            assert!(
                send_and_continue(&mut sender, queued.try_recv().unwrap(), ready(Ok(()))).await
            );
            for error in [
                AppError::Authentication("已注销".into()),
                AppError::ServiceUnavailable("校验不可用".into()),
            ] {
                assert!(
                    !send_and_continue(&mut sender, queued.try_recv().unwrap(), ready(Err(error)))
                        .await
                );
            }
            assert!(
                !send_and_continue(&mut sender, Message::Close(None), async {
                    panic!("关闭帧无需查询会话")
                })
                .await
            );
            assert!(
                matches!(sent.as_slice(), [Message::Text(text), Message::Close(None)] if text.as_str() == "hello")
            );
        });
    }

    #[test]
    fn ack_rechecks_session_before_writing_for_the_ticket_identity() {
        run(async {
            let (ticket, localizer) = frame_inputs();
            let (outbound, mut queued) = mpsc::channel(1);
            let raw = r#"{"v":1,"type":"ack","ids":["9","9007199254740993"]}"#;
            let steps = Cell::new(0);
            handle_client_frame(
                &ticket,
                &localizer,
                Locale::DEFAULT,
                &outbound,
                raw,
                async {
                    assert_eq!(steps.replace(1), 0);
                    Ok(())
                },
                async |tenant, user, ids| {
                    assert_eq!(steps.replace(2), 1);
                    assert_eq!((tenant, user), ("tenant-a", 41));
                    assert_eq!(ids, &[9, 9_007_199_254_740_993]);
                    Ok(2)
                },
            )
            .await
            .unwrap();
            assert_eq!(steps.get(), 2);
            assert!(matches!(queued.try_recv(), Ok(Message::Text(text)) if text.as_str() == raw));
            for error in [
                AppError::Authentication("已撤权".into()),
                AppError::ServiceUnavailable("校验不可用".into()),
            ] {
                let code = error.error_code();
                let result = handle_client_frame(
                    &ticket,
                    &localizer,
                    Locale::DEFAULT,
                    &outbound,
                    raw,
                    ready(Err(error)),
                    async |_, _, _| panic!("会话校验失败不能修改送达状态"),
                )
                .await;
                assert_eq!(result.unwrap_err().error_code(), code);
                assert!(matches!(
                    queued.try_recv(),
                    Err(mpsc::error::TryRecvError::Empty)
                ));
            }
        });
    }

    #[test]
    fn rejected_ack_input_neither_checks_session_nor_writes_receipts() {
        run(async {
            let (ticket, localizer) = frame_inputs();
            let (outbound, mut queued) = mpsc::channel(1);
            for (ids, code) in [
                (vec![], "acknowledge_limit"),
                (vec!["1"; 101], "acknowledge_limit"),
                (vec!["0"], "invalid_message_id"),
            ] {
                let raw = serde_json::json!({"v":1, "type":"ack", "ids":ids}).to_string();
                handle_client_frame(
                    &ticket,
                    &localizer,
                    Locale::DEFAULT,
                    &outbound,
                    &raw,
                    async { panic!("非法 ACK 不应查询会话") },
                    async |_, _, _| panic!("非法 ACK 不能修改送达状态"),
                )
                .await
                .unwrap();
                let Message::Text(text) = queued.try_recv().unwrap() else {
                    panic!("应收到协议错误帧");
                };
                let frame: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
                assert_eq!(frame["code"], code);
            }
        });
    }
}
