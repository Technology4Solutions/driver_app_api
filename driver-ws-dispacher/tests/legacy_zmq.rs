use driver_ws_dispacher::{legacy_zmq, websocket_router, AppState};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sqlx::mysql::MySqlPoolOptions;
use std::time::Duration;
use tokio_tungstenite::{connect_async, tungstenite::Message};
use zeromq::{Socket, SocketSend};

#[tokio::test]
async fn legacy_push_reaches_wamp_subscriber_and_shutdown_releases_listener() {
    let pool = MySqlPoolOptions::new()
        .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    let state = AppState::new(pool, "test".into(), "test".into());
    let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("tcp://{}", reservation.local_addr().unwrap());
    drop(reservation);
    let socket = legacy_zmq::bind(&endpoint).await.unwrap();
    assert!(
        legacy_zmq::bind(&endpoint).await.is_err(),
        "occupied ports must fail rather than silently selecting another"
    );
    let input_state = state.clone();
    let input = tokio::spawn(async move { legacy_zmq::serve(Some(socket), input_state).await });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/sb_wss/", listener.local_addr().unwrap());
    let app = websocket_router(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut client, _) = connect_async(url).await.unwrap();
    let welcome = tokio::time::timeout(Duration::from_secs(3), client.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(welcome.to_text().unwrap()).unwrap()[0],
        0
    );
    let channel = "CHANNEL_REAXIUM_SCHOOL_BUSINESS_1";
    client
        .send(Message::Text(json!([5, channel]).to_string().into()))
        .await
        .unwrap();
    client.send(Message::Ping(vec![1].into())).await.unwrap();
    assert!(matches!(
        client.next().await.unwrap().unwrap(),
        Message::Pong(_)
    ));

    let mut producer = zeromq::PushSocket::new();
    producer.connect(&endpoint).await.unwrap();
    producer.send("invalid JSON".into()).await.unwrap();
    let content = json!({"device_id":699,"traffic_label":"ACCESS_TRAFFIC","channels":[channel]});
    let envelope = json!({"channel":channel,"content":content});
    producer.send(envelope.to_string().into()).await.unwrap();
    let received = tokio::time::timeout(Duration::from_secs(3), client.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(received.to_text().unwrap()).unwrap(),
        json!([8, channel, envelope])
    );

    state.shutdown.send_replace(true);
    tokio::time::timeout(Duration::from_secs(3), input)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    producer.close().await;
    let rebound = legacy_zmq::bind(&endpoint).await.unwrap();
    rebound.close().await;
    server.abort();
}
