use super::*;
pub async fn welcome(s: &mut Store<'_>, user: &Value, edited: bool) {
    // Cloud deliberately catches failures in sendWelComeEmail.
    if let Err(e) = prepare(s, user, edited).await {
        tracing::warn!(error=%e,"user activation preparation failed");
    }
}
async fn prepare(s: &mut Store<'_>, user: &Value, edited: bool) -> Result<(), Error> {
    let email = &user["email"];
    let id = &user["user_id"];
    if empty(email) {
        return Ok(());
    }
    let login = s
        .one(
            "SELECT user_id FROM user_access_data WHERE user_id=? AND access_type_id=1 LIMIT 1",
            &[id.clone()],
        )
        .await?
        .is_some();
    if login && !edited {
        return Ok(());
    }
    if login {
        s.exec("UPDATE user_access_data SET user_login_name=?,user_password='reaxiumPassNone' WHERE user_id=? AND access_type_id=1",&[email.clone(),id.clone()]).await?;
    }
    if !login&&!edited&&s.one("SELECT security_tokens_id FROM security_tokens WHERE user_id=? AND status_id=1 LIMIT 1",&[id.clone()]).await?.is_some(){return Ok(());}
    let today = chrono::Utc::now()
        .with_timezone(&chrono_tz::America::New_York)
        .format("%Y-%m-%d")
        .to_string();
    if s.one(
        "SELECT security_tokens_id FROM security_tokens WHERE DATE(create_date)>=? LIMIT 1",
        &[json!(today)],
    )
    .await?
    .is_none()
    {
        s.exec(
            "UPDATE security_tokens SET status_id=3 WHERE status_id=1 AND DATE(create_date)<?",
            &[json!(today)],
        )
        .await?;
    }
    let alphabet = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let token = loop {
        let mut random = [0u8; 10];
        getrandom::getrandom(&mut random).map_err(|_| "random unavailable")?;
        let token = random
            .iter()
            .map(|i| alphabet[*i as usize % alphabet.len()] as char)
            .collect::<String>();
        if s.one("SELECT security_tokens_id FROM security_tokens WHERE token=? AND status_id NOT IN (2,3) LIMIT 1",&[json!(token)]).await?.is_none(){break token;}
    };
    s.entity(
        "security_tokens",
        json!({"user_id":id,"token":token,"status_id":1}),
        false,
    )
    .await?;
    // Actual SendEmailService call is commented out in Cloud. Do not send email here.
    Ok(())
}
pub async fn utility(p: &Value, user: &Value, host: &str) -> Result<Value, Error> {
    let prospect = scalar(field(&p["Users"], "url_prospect")?);
    let dev = ["localhost", "127.0.0.1"].contains(&host.to_lowercase().as_str())
        || host.to_lowercase().split('-').next() == Some("dev");
    let target = format!(
        "https://{}cloud-utilitary-{prospect}wizard/user/UserLogic/createUser",
        if dev { "dev-" } else { "" }
    );
    let url = reqwest::Url::parse(&target).map_err(|_| "Invalid central Reaxium URL")?;
    let domain = url.host_str().ok_or("Invalid central Reaxium URL")?;
    let central = std::env::var("CENTRAL_REAXIUM_URL")
        .ok()
        .and_then(|v| reqwest::Url::parse(&v).ok());
    let same = central.as_ref().is_some_and(|c| c.origin() == url.origin());
    if !same
        && !(url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && (domain == "reaxium.com" || domain.ends_with(".reaxium.com")))
    {
        return Err("Invalid central Reaxium URL".into());
    }
    let body = json!({"ReaxiumParameters":{"UserLogic":{"user_id":user["user_id"],"firstname":field(&p["Users"],"first_name")?,"lastname":field(&p["Users"],"first_last_name")?,"profile_id":8,"document_id":user["document_id"]}}});
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .post(url)
        .json(&body)
        .send()
        .await
        .map_err(|_| "Call Petition Not Was Possible, Status Code: 0")?;
    if response.status().as_u16() != 200 {
        return Err(format!(
            "Call Petition Not Was Possible, Status Code: {}",
            response.status().as_u16()
        )
        .into());
    }
    Ok(response.json::<Value>().await.unwrap_or(Value::Null))
}
