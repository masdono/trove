//! Needs an empty PostgreSQL database:
//! TROVE_TEST_DATABASE_URL=postgres://... cargo test -p redis-control -- --ignored
use redis_control::migrations::{get_applied_migrations, run_migrations};
use sqlx::PgPool;

#[tokio::test]
#[ignore = "needs TROVE_TEST_DATABASE_URL"]
async fn fresh_database_migrates_once_even_when_nodes_race() {
    let url = std::env::var("TROVE_TEST_DATABASE_URL").expect("TROVE_TEST_DATABASE_URL");
    let pool = PgPool::connect(&url).await.unwrap();
    let (a, b) = tokio::join!(run_migrations(&pool), run_migrations(&pool));
    a.unwrap();
    b.unwrap();
    run_migrations(&pool).await.unwrap();
    assert_eq!(get_applied_migrations(&pool).await.unwrap().len(), 5);
}
