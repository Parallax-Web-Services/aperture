#[cfg(feature = "foundationdb")]
use aperture::database::Connection;
use aperture::database::{DatabaseError, DatabaseManager};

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

#[test]
fn retired_and_unselected_drivers_are_rejected() {
    for options in [
        serde_json::json!({"driver": "tarantool", "address": "127.0.0.1:3301"}),
        serde_json::json!({"driver": "picodata", "url_env": "OLD_PG_URL"}),
        serde_json::json!({"driver": "voltdb"}),
    ] {
        let config = serde_json::json!({"connections": {"old": options}});
        assert!(matches!(
            DatabaseManager::from_json(&serde_json::to_vec(&config).unwrap()),
            Err(DatabaseError::ParseConfig { .. })
        ));
    }
}

#[cfg(not(feature = "foundationdb"))]
#[test]
fn configuring_foundationdb_requires_the_native_feature() {
    let config =
        br#"{"connections":{"ledger":{"driver":"foundationdb","cluster_file":"fdb.cluster"}}}"#;
    assert!(matches!(
        DatabaseManager::from_json(config),
        Err(DatabaseError::FoundationDbUnavailable(name)) if name == "ledger"
    ));
}

#[cfg(feature = "foundationdb")]
#[tokio::test]
async fn invalid_cluster_file_paths_cannot_select_an_implicit_database() {
    for path in ["", "  ", "private\0path"] {
        let config = serde_json::json!({"connections": {"ledger": {"driver": "foundationdb", "cluster_file": path}}});
        let manager = DatabaseManager::from_json(&serde_json::to_vec(&config).unwrap()).unwrap();
        assert!(matches!(
            manager.connection("ledger").await,
            Err(DatabaseError::InvalidOptions {
                driver: "foundationdb",
                ..
            })
        ));
    }
}

#[cfg(feature = "foundationdb")]
#[tokio::test]
#[ignore = "uses the disposable engines started by tests/database_fixtures.py"]
async fn native_round_trip_on_all_four_engines() {
    let manager = DatabaseManager::from_env().unwrap();
    assert_eq!(manager.default_name().unwrap(), "orders");

    let orders = manager.default_connection().await.unwrap();
    assert!(std::ptr::eq(
        orders,
        manager.connection("orders").await.unwrap()
    ));
    let Connection::YugabyteDb(pool) = orders else {
        panic!("wrong YugabyteDB driver")
    };
    let servers: i64 = sqlx::query_scalar("SELECT count(*) FROM yb_servers()")
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(servers >= 1);
    sqlx::raw_sql("CREATE TABLE aperture_fixture (id BIGINT PRIMARY KEY, value TEXT)")
        .execute(pool)
        .await
        .unwrap();
    let mut order = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO aperture_fixture VALUES ($1, $2)")
        .bind(1_i64)
        .bind("aperture")
        .execute(&mut *order)
        .await
        .unwrap();
    order.commit().await.unwrap();
    let value: String = sqlx::query_scalar("SELECT value FROM aperture_fixture WHERE id = $1")
        .bind(1_i64)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(value, "aperture");

    let Connection::FoundationDb(db) = manager.connection("ledger").await.unwrap() else {
        panic!("wrong FoundationDB driver");
    };
    let key = b"aperture/fixture/ledger";
    let stale = db.create_trx().unwrap();
    assert!(stale.get(key, false).await.unwrap().is_none());
    let write = db.create_trx().unwrap();
    write.set(key, b"accepted");
    write.commit().await.unwrap();
    stale.set(key, b"outdated");
    assert_eq!(stale.commit().await.unwrap_err().code(), 1020); // FDB not_committed
    let read = db.create_trx().unwrap();
    assert_eq!(
        read.get(key, false).await.unwrap().unwrap().as_ref(),
        b"accepted"
    );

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
