use super::*;
use axum::{body::Body, http::{Request, StatusCode}, routing::post, Router};
use http_body_util::BodyExt;
use tower::ServiceExt;

fn body(p: Value) -> Value {json!({"ReaxiumParameters":{"Referral":p}})}
#[test]
fn validation_casts_and_php_empty_values_match_cloud() {
    for (action,field) in [(Action::Save,"business_id"),(Action::Edit,"referral_id"),(Action::List,"submitter_user_id"),(Action::Detail,"referral_id"),(Action::Behaviors,"business_id")] {
        assert_eq!(parameters(&json!({}),action).unwrap_err(),"Invalid Json Header");
        assert_eq!(parameters(&body(json!({})),action).unwrap_err(),format!("Missing parameter: {field}"));
    }
    assert!(parameters(&body(json!({"business_id":0,"submitter_user_id":0})),Action::Save).is_ok());
    assert_eq!(parameters(&body(json!({"business_id":"x UNION SELECT y","submitter_user_id":1})),Action::Save).unwrap_err(),"SQL Injection Attack Detected in field business_id");
    assert_eq!(ids(&json!([1,"2x",0,-1,{"user_id":3},{"id":9}]),"user_id"),vec![1,2,3]);
    for v in [json!(null),json!(false),json!(0),json!("0"),json!(""),json!([]),json!({})] {assert!(!nonempty(&v));}
    assert!(nonempty(&json!("false")));
}

#[tokio::test]
async fn all_routes_require_auth_and_preserve_raw_json_validation_envelopes() {
    let pool=sqlx::mysql::MySqlPoolOptions::new().connect_lazy("mysql://unused:unused@127.0.0.1:1/unused").unwrap();
    for method in ["save","edit","listForDriver","detail","listBehaviorItems"] {
        for prefix in ["","/school_bus_cloud"] {
            let path=format!("{prefix}/Referral/{method}");
            let response=crate::router(crate::telemetry::Metrics::new().unwrap()).oneshot(Request::post(&path).body(Body::from("{}")).unwrap()).await.unwrap();
            assert_eq!(response.status(),StatusCode::UNAUTHORIZED,"{path}");
        }
    }
    let app=Router::new().route("/save",post(save)).layer(Extension(pool)).layer(Extension(crate::auth_sessions::Identity{user_id:1,session_id:"test".into()}));
    for (payload,message) in [("not JSON","Invalid Json Header"),(r#"{"ReaxiumParameters":{"Referral":{}}}"#,"Missing parameter: business_id")] {
        let response=app.clone().oneshot(Request::post("/save").header("content-type","application/x-www-form-urlencoded").body(Body::from(payload)).unwrap()).await.unwrap();
        assert_eq!(response.status(),StatusCode::OK);
        let value:Value=serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(value,reply(json!(3),message,json!([])));
    }
}

fn sample() -> Value {
    json!({"device_id":"tablet-1","local_id":1,"business_id":7,"submitter_user_id":10,
        "incident_datetime":"2026-12-16 10:00:00","submission_datetime":"2026-12-16 11:00:00",
        "bus_number":"BUS-1","route_id":"4","route_number":"R4","details":"Incident details",
        "student_ids":[20,{"user_id":21},0],"behavior_item_ids":[1,{"id":2},999],
        "photo_local_paths":["/storage/emulated/not-uploaded.jpg"]})
}
async fn count(pool: &MySqlPool, sql: &str, id: i64) -> i64 {
    sqlx::query_scalar(sql).bind(id).fetch_one(pool).await.unwrap()
}

#[tokio::test]
#[ignore = "requires dedicated empty REFERRAL_SERVICES_TEST_DATABASE_URL"]
async fn mysql_create_resync_edit_visibility_catalog_paging_and_rollback() {
    let pool=MySqlPool::connect(&std::env::var("REFERRAL_SERVICES_TEST_DATABASE_URL").unwrap()).await.unwrap();
    let name:String=sqlx::query_scalar("SELECT DATABASE()").fetch_one(&pool).await.unwrap();
    assert_eq!(name,"referral_services_test","only use the disposable test schema");
    sqlx::raw_sql(include_str!("../../tests/fixtures/referral_services.sql")).execute(&pool).await.unwrap();
    let p=sample();
    let created=write::save(&pool,&p).await.unwrap();let id=integer(&created["referral_id"]);
    assert_eq!(created["local_id"],1);
    assert_eq!(count(&pool,"SELECT COUNT(*) FROM referral_student WHERE referral_id=?",id).await,2);
    assert_eq!(count(&pool,"SELECT COUNT(*) FROM referral_behavior_selection WHERE referral_id=?",id).await,2);
    assert_eq!(count(&pool,"SELECT COUNT(*) FROM referral_photo WHERE referral_id=?",id).await,0,"local photo paths must be ignored");
    assert_eq!(count(&pool,"SELECT management_unread FROM referral WHERE id=?",id).await,1);
    sqlx::query("INSERT INTO referral_photo(referral_id,file_path,storage_url) VALUES (?,'kept.jpg','https://assets.test//referral_photos/kept.jpg')").bind(id).execute(&pool).await.unwrap();
    sqlx::query("UPDATE referral SET management_unread=0 WHERE id=?").bind(id).execute(&pool).await.unwrap();
    let mut resync=p.clone();resync["student_ids"]=json!([20]);resync["behavior_item_ids"]=json!([1]);
    assert_eq!(write::save(&pool,&resync).await.unwrap()["referral_id"],id);
    assert_eq!(count(&pool,"SELECT COUNT(*) FROM referral_student WHERE referral_id=?",id).await,1);
    assert_eq!(count(&pool,"SELECT COUNT(*) FROM referral_photo WHERE referral_id=?",id).await,1);
    assert_eq!(count(&pool,"SELECT management_unread FROM referral WHERE id=?",id).await,0,"resync does not re-flag management");
    assert!(write::edit(&pool,&json!({"referral_id":99999,"submitter_user_id":10})).await.unwrap_err().to_string().contains("Referral not found."));
    assert_eq!(write::edit(&pool,&json!({"referral_id":id,"submitter_user_id":11})).await.unwrap_err().to_string(),"You are not allowed to edit this referral.");
    sqlx::query("INSERT INTO referral_photo(referral_id,file_path,storage_url) VALUES (?,'/storage/emulated/legacy.jpg',NULL)").bind(id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO referral_comment(referral_id,author_user_id,comment_text,is_management,visible_to_driver,created_at) VALUES (?,30,'public',1,1,'2026-12-16 12:00:00'),(?,30,'internal',1,0,'2026-12-16 13:00:00')").bind(id).bind(id).execute(&pool).await.unwrap();
    let driver=json!({"referral_id":id,"requester_user_id":10,"requester_role":"DRIVER"});
    let detail=read::detail(&pool,&driver).await.unwrap();
    assert_eq!(detail["comments"].as_array().unwrap().len(),1);
    assert_eq!(detail["comments"][0]["author_name"],"Manager One");
    assert_eq!(detail["photos"].as_array().unwrap().len(),1);
    assert_eq!(detail["photos"][0]["url"],"https://assets.test/referral_photos/kept.jpg");
    assert_eq!(detail["students"][0]["document_id"],"DOC20");
    assert_eq!(detail["incident_datetime"],"2026-12-16 10:00:00","raw PDO SQL date format");
    assert_eq!(read::detail(&pool,&json!({"referral_id":id,"requester_user_id":11,"requester_role":"driver"})).await.unwrap_err().to_string(),"Access denied: drivers can only view their own referrals.");
    let management=read::detail(&pool,&json!({"referral_id":id,"requester_user_id":30,"requester_role":"management"})).await.unwrap();
    assert_eq!(management["comments"].as_array().unwrap().len(),2);
    let list=read::list(&pool,&json!({"submitter_user_id":10})).await.unwrap();
    assert_eq!(list["items"][0]["last_comment_at"],"2026-12-16 12:00:00");
    assert_eq!(list["items"][0]["photo_count"],2,"count includes legacy unusable photos");
    assert_eq!(list["items"][0]["submitter"]["name"],"Driver One");
    let edit=json!({"referral_id":id,"submitter_user_id":10,"details":"Edited","student_ids":[21],"behavior_item_ids":[2],"removed_photo_ids":[1,9999],"status":"Closed"});
    assert_eq!(write::edit(&pool,&edit).await.unwrap()["status"],"Modified");
    assert_eq!(count(&pool,"SELECT management_unread FROM referral WHERE id=?",id).await,1);
    assert_eq!(count(&pool,"SELECT COUNT(*) FROM referral_status_history WHERE referral_id=?",id).await,1);
    write::edit(&pool,&edit).await.unwrap();
    assert_eq!(count(&pool,"SELECT COUNT(*) FROM referral_status_history WHERE referral_id=?",id).await,1,"already Modified must not add history");
    sqlx::query("UPDATE referral SET status='Closed' WHERE id=?").bind(id).execute(&pool).await.unwrap();
    assert_eq!(write::edit(&pool,&edit).await.unwrap_err().to_string(),"Closed referrals cannot be edited.");
    let catalog=read::behaviors(&pool,&json!({"business_id":7})).await.unwrap();assert_eq!(catalog["items"].as_array().unwrap().len(),1);
    let catalog=read::behaviors(&pool,&json!({"business_id":7,"include_inactive":1})).await.unwrap();assert_eq!(catalog["items"].as_array().unwrap().len(),2);
    assert_eq!(catalog["items"][0]["id"],2,"sort_order controls catalog order");
    // Old open referrals stay visible; old closed referrals require explicit date filters.
    sqlx::raw_sql("INSERT INTO referral(device_id,local_id,business_id,submitter_user_id,incident_datetime,submission_datetime,status) VALUES ('old',1,7,10,'2000-01-01 12:00:00','2000-01-01','Closed'),('old',2,7,10,'2000-01-01 12:00:00','2000-01-01','Submitted'),('other',1,7,11,'2000-01-01','2000-01-01','Submitted')").execute(&pool).await.unwrap();
    let list=read::list(&pool,&json!({"submitter_user_id":10,"page":-1,"page_size":999})).await.unwrap();
    assert_eq!(list["page"],1);assert_eq!(list["page_size"],200);assert_eq!(list["total"],2);
    let list=read::list(&pool,&json!({"submitter_user_id":10,"incident_from":"2000-01-01T14:00:00Z","incident_to":"2000-01-01","page_size":1,"page":2})).await.unwrap();
    assert_eq!(list["total"],2);assert_eq!(list["items"].as_array().unwrap().len(),1);
    let other=write::save(&pool,&json!({"business_id":7,"submitter_user_id":10,"student_ids":[999]})).await;
    assert!(other.is_err(),"FK failure must roll back parent insertion");
    assert_eq!(count(&pool,"SELECT COUNT(*) FROM referral WHERE submitter_user_id=?",10).await,3);
    let mut failed_resync=p.clone();failed_resync["student_ids"]=json!([999]);
    assert!(write::save(&pool,&failed_resync).await.is_err());
    assert_eq!(count(&pool,"SELECT COUNT(*) FROM referral_student WHERE referral_id=?",id).await,1,"child replacement is rolled back");
    let details:Option<String>=sqlx::query_scalar("SELECT details FROM referral WHERE id=?").bind(id).fetch_one(&pool).await.unwrap();assert_eq!(details.as_deref(),Some("Edited"));
}

// The PHP oracle executes Cloud's unmodified controller/validator against a
// second disposable schema. Authentication is verified separately above.
#[tokio::test]
#[ignore = "requires dedicated REFERRAL_SERVICES_TEST_DATABASE_URL and REFERRAL_CLOUD_ORACLE_URL"]
async fn cloud_controller_response_parity() {
    let pool=MySqlPool::connect(&std::env::var("REFERRAL_SERVICES_TEST_DATABASE_URL").unwrap()).await.unwrap();
    let database:String=sqlx::query_scalar("SELECT DATABASE()").fetch_one(&pool).await.unwrap();assert_eq!(database,"referral_services_test");
    sqlx::raw_sql(include_str!("../../tests/fixtures/referral_services.sql")).execute(&pool).await.unwrap();
    let base=std::env::var("REFERRAL_CLOUD_ORACLE_URL").unwrap();
    let client=reqwest::Client::new();
    client.post(format!("{base}/reset")).send().await.unwrap().error_for_status().unwrap();
    let mut resync=sample();resync["student_ids"]=json!([20]);resync["photo_urls"]=json!(["https://assets.test//referral_photos/a.jpg"]);
    let sequence=vec![
        ("save",sample()),("save",resync),
        ("listBehaviorItems",json!({"business_id":7})),
        ("listBehaviorItems",json!({"business_id":7,"include_inactive":1})),
        ("detail",json!({"referral_id":1,"requester_user_id":11,"requester_role":"driver"})),
        ("detail",json!({"referral_id":1,"requester_user_id":10,"requester_role":"driver"})),
        ("edit",json!({"referral_id":1,"submitter_user_id":11})),
        ("edit",json!({"referral_id":1,"submitter_user_id":10,"details":"Edited","student_ids":[21],"behavior_item_ids":[2]})),
        ("edit",json!({"referral_id":1,"submitter_user_id":10,"details":"Edited again"})),
        ("detail",json!({"referral_id":1,"requester_user_id":10,"requester_role":"driver"})),
        ("listForDriver",json!({"submitter_user_id":10,"page_size":999})),
        ("save",json!({})),
    ];
    fn normalize(value: &mut Value) {
        match value {
            Value::Object(o) => for (key,v) in o {
                if ["created_at","updated_at"].contains(&key.as_str()) && !v.is_null() {*v=json!("<generated-time>");} else {normalize(v);}
            },
            Value::Array(a) => for v in a {normalize(v);},
            _ => (),
        }
    }
    for (method,p) in sequence {
        let expected:Value=client.post(format!("{base}/Referral/{method}")).json(&body(p.clone())).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        let action=match method {"save"=>Action::Save,"edit"=>Action::Edit,"detail"=>Action::Detail,"listForDriver"=>Action::List,_=>Action::Behaviors};
        let Json(mut actual)=handle(pool.clone(),Ok(Bytes::from(body(p).to_string())),action).await;
        let mut expected=expected;
        normalize(&mut actual);normalize(&mut expected);
        assert_eq!(actual,expected,"Cloud response differs for {method}");
    }
    let sql="INSERT INTO referral_comment(referral_id,author_user_id,comment_text,is_management,visible_to_driver,created_at) VALUES(1,30,'visible',1,1,'2026-01-01'),(1,30,'hidden',1,0,'2026-01-02'); INSERT INTO referral_photo(referral_id,file_path) VALUES(1,'/storage/emulated/local.jpg'); UPDATE referral SET status='Closed' WHERE id=1";
    sqlx::raw_sql(sql).execute(&pool).await.unwrap();
    client.post(format!("{base}/sql")).body(sql).send().await.unwrap().error_for_status().unwrap();
    for role in ["driver","management"] {
        let p=json!({"referral_id":1,"requester_user_id":10,"requester_role":role});
        let mut expected:Value=client.post(format!("{base}/Referral/detail")).json(&body(p.clone())).send().await.unwrap().json().await.unwrap();
        let Json(mut actual)=handle(pool.clone(),Ok(Bytes::from(body(p).to_string())),Action::Detail).await;
        normalize(&mut actual);normalize(&mut expected);assert_eq!(actual,expected);
    }
}
