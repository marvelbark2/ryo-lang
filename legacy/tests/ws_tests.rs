mod common;
use common::*;

use futures_util::SinkExt;
use futures_util::future::join_all;
use tokio_tungstenite::tungstenite::Message;

// ── WebSocket tests ───────────────────────────────────────────────────────────

#[tokio::test(flavor = "current_thread")]
async fn live_server_websocket_echo_handles_open_and_text() {
    let src = r#"
        server {
            ws "/ws" (ctx) {
                on open {
                    socket.send("connected")
                }

                on text(msg) {
                    socket.send($"echo:{msg}")
                }
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        let port = addr.port();
        eprintln!("WebSocket test server running on port {port}");
        let url = format!("ws://127.0.0.1:{}/ws", port);
        let (mut socket, _) = tokio_tungstenite::connect_async(url)
            .await
            .expect("connect websocket");

        let msg = recv_ws_text(&mut socket).await;
        eprintln!("Received WebSocket message: {msg}");
        assert_eq!(msg, "connected");

        socket
            .send(Message::Text("hello".into()))
            .await
            .expect("send websocket text");
        assert_eq!(recv_ws_text(&mut socket).await, "echo:hello");

        socket.close(None).await.expect("close websocket");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_websocket_room_broadcasts_to_all_members() {
    let src = r#"
        server {
            ws "/chat/{room}" (ctx) {
                on open {
                    socket.join(room)
                    socket.send($"joined:{room}:{socket.room_size(room)}")
                }

                on text(msg) {
                    let name = ctx.req.query.name ?? "anon"
                    socket.broadcast_all(room, $"{name}:{msg}")
                }

                on close(info) {
                    socket.leave(room)
                }
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        let url1 = format!("ws://127.0.0.1:{}/chat/lobby?name=alice", addr.port());
        let url2 = format!("ws://127.0.0.1:{}/chat/lobby?name=bob", addr.port());

        let (mut alice, _) = tokio_tungstenite::connect_async(url1)
            .await
            .expect("connect alice websocket");
        assert_eq!(recv_ws_text(&mut alice).await, "joined:lobby:1");

        let (mut bob, _) = tokio_tungstenite::connect_async(url2)
            .await
            .expect("connect bob websocket");
        assert_eq!(recv_ws_text(&mut bob).await, "joined:lobby:2");

        alice
            .send(Message::Text("hi".into()))
            .await
            .expect("send broadcast text");

        assert_eq!(recv_ws_text(&mut alice).await, "alice:hi");
        assert_eq!(recv_ws_text(&mut bob).await, "alice:hi");

        alice.close(None).await.expect("close alice websocket");
        bob.close(None).await.expect("close bob websocket");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_websocket_store_counter_barrier_serializes_open_actions() {
    let src = r#"
        store ClientCounter {
            let remaining = 32

            action connected() {
                remaining = remaining - 1
                return remaining
            }
        }

        server {
            state {
                clients = ClientCounter()
            }

            ws "/?name" (ctx) {
                on open {
                    socket.join("room")
                    let remaining = state.clients.connected()

                    if remaining == 0 {
                        socket.broadcast_all("room", "ready")
                    }
                }
            }
        }
    "#;

    with_server(src, true, |addr| async move {
        let connects = (0..32).map(|i| async move {
            let url = format!("ws://127.0.0.1:{}/?name={i}", addr.port());
            tokio_tungstenite::connect_async(url)
                .await
                .expect("connect websocket")
                .0
        });

        let mut sockets = join_all(connects).await;
        for socket in &mut sockets {
            assert_eq!(recv_ws_text(socket).await, "ready");
        }

        for socket in &mut sockets {
            socket.close(None).await.expect("close websocket");
        }
    })
    .await;
}
