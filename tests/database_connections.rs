use aperture::database::{Connection, DatabaseError, DatabaseManager};
use tarantool_rs::ExecutorExt;

#[tokio::test]
async fn configuration_is_lazy_and_requires_an_explicit_default() {
    let manager = DatabaseManager::from_json(
        br#"{"connections":{"unused":{"driver":"valkey","url_env":"APERTURE_TEST_UNUSED_VALKEY_URL"}}}"#,
    )
    .unwrap();
    assert!(matches!(
        manager.default_name(),
        Err(DatabaseError::NoDefault)
    ));
    assert!(matches!(
        manager.connection("missing").await,
        Err(DatabaseError::UnknownConnection(name)) if name == "missing"
    ));

    assert!(matches!(
        DatabaseManager::from_json(br#"{"default":"missing","connections":{}}"#),
        Err(DatabaseError::UnknownConnection(name)) if name == "missing"
    ));
}

#[test]
fn unknown_driver_options_are_rejected_without_echoing_values() {
    let result = DatabaseManager::from_json(
        br#"{"connections":{"bad":{"driver":"valkey","url":"redis://:hidden@127.0.0.1:6379"}}}"#,
    );
    let Err(error) = result else {
        panic!("inline URL unexpectedly accepted")
    };
    assert!(matches!(error, DatabaseError::ParseConfig { .. }));
    assert!(!error.to_string().contains("hidden"));
}

#[tokio::test]
#[ignore = "uses the disposable engines started by tests/database_fixtures.py"]
async fn native_round_trip_on_all_four_engines() {
    let manager = DatabaseManager::from_env().unwrap();
    assert_eq!(manager.default_name().unwrap(), "orders");

    let picodata = manager.default_connection().await.unwrap();
    assert!(std::ptr::eq(
        picodata,
        manager.connection("orders").await.unwrap()
    ));
    let Connection::Picodata(pool) = picodata else {
        panic!("wrong Picodata driver")
    };
    sqlx::raw_sql("CREATE TABLE aperture_fixture (id INTEGER PRIMARY KEY, value TEXT)")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO aperture_fixture VALUES ($1, $2)")
        .bind(1_i64)
        .bind("aperture")
        .execute(pool)
        .await
        .unwrap();
    let value: String = sqlx::query_scalar("SELECT value FROM aperture_fixture WHERE id = $1")
        .bind(1_i64)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(value, "aperture");

    let Connection::Tarantool(connection) = manager.connection("auctions").await.unwrap() else {
        panic!("wrong Tarantool driver");
    };
    let space = connection.space("aperture_fixture").await.unwrap().unwrap();
    space.replace((1, "aperture")).await.unwrap();
    let rows: Vec<(i64, String)> = space.select(None, None, None, (1,)).await.unwrap();
    assert_eq!(rows, [(1, "aperture".to_owned())]);

    let Connection::Aerospike(client) = manager.connection("players").await.unwrap() else {
        panic!("wrong Aerospike driver");
    };
    let key = aerospike::Key::new("test", "aperture_fixture", "1".into()).unwrap();
    let bin = aerospike::Bin::new("value", aerospike::Value::String("aperture".to_owned()));
    client
        .put(&aerospike::WritePolicy::default(), &key, &[bin])
        .await
        .unwrap();
    let record = client
        .get(&aerospike::ReadPolicy::default(), &key, ["value"])
        .await
        .unwrap();
    assert_eq!(
        record.bins.get("value"),
        Some(&aerospike::Value::String("aperture".to_owned()))
    );

    let Connection::Valkey(connection) = manager.connection("sessions").await.unwrap() else {
        panic!("wrong Valkey driver");
    };
    let mut connection = connection.clone();
    redis::cmd("SET")
        .arg(("aperture:fixture", "aperture"))
        .query_async::<()>(&mut connection)
        .await
        .unwrap();
    let value: String = redis::cmd("GET")
        .arg("aperture:fixture")
        .query_async(&mut connection)
        .await
        .unwrap();
    assert_eq!(value, "aperture");
}
