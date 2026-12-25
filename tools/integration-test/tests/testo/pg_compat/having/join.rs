use super::*;

#[derive(Clone, Copy, Debug, Serialize)]
struct Joined;

impl Action for Joined {
    type TState = State;
    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for Joined {
    type Output = ();
    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(&mut client, "CREATE TABLE Persons (id TEXT, name TEXT)").await?;
        sql(
            &mut client,
            "CREATE TABLE Orders (owner TEXT, amount INTEGER)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Persons (id,name) VALUES ('1','Alice'),('u2','Bob'),('u3','Cara')",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Orders (owner,amount) VALUES ('1',10),('1',20),('u2',30)",
        )
        .await?;
        let join = "FROM Persons p LEFT JOIN Orders o ON p.id=o.owner";
        for predicate in [
            "p.name LIKE 'A_ice'",
            "p.name ILIKE 'a_ICE'",
            "p.id = CAST(1 AS TEXT)",
        ] {
            let sql = format!(
                "SELECT p.name, COUNT(*) {join} WHERE {predicate} \
                               GROUP BY p.name HAVING COUNT(*) > 0"
            );
            rows(&mut client, &sql, &[&[Some("Alice"), Some("2")]]).await?;
        }
        let page = format!(
            "(SELECT p.name {join} GROUP BY p.name HAVING COUNT(*) > 0 \
                            ORDER BY p.name LIMIT 2) OFFSET 1"
        );
        rows(&mut client, &page, &[&[Some("Bob")], &[Some("Cara")]]).await?;
        rows(
            &mut client,
            &format!("SELECT 1 / COUNT(*) {join} WHERE p.name = 'nobody' HAVING true LIMIT 0"),
            &[],
        )
        .await?;
        prepared(
            &mut client,
            &format!("SELECT p.name,COUNT(*) {join} GROUP BY p.name HAVING COUNT(*)>$1"),
            &["name", "count"],
            &[25, 20],
            &[&[Some("Alice"), Some("2")]],
        )
        .await?;
        prepared(
            &mut client,
            &format!(
                "(SELECT LOWER(p.name) AS who,COUNT(*) AS n {join} GROUP BY LOWER(p.name) HAVING COUNT(*)>$1)"
            ),
            &["who", "n"],
            &[25, 20],
            &[&[Some("alice"), Some("2")]],
        )
        .await?;
        for group in ["p.name", "1", "user_name", "p.name,1"] {
            let text=format!("SELECT p.name AS user_name,COUNT(*) AS n {join} GROUP BY {group} HAVING COUNT(*)>1 LIMIT 1");
            let response = rows(&mut client, &text, &[&[Some("Alice"), Some("2")]]).await?;
            assert_eq!(response.labels, ["user_name", "n"]);
        }
        rows(&mut client,&format!("SELECT p.name,COUNT(*),COUNT(o.owner) {join} GROUP BY p.name HAVING COUNT(o.owner)=0"),&[&[Some("Cara"),Some("1"),Some("0")]]).await?;
        rows(&mut client,&format!("SELECT p.name,COUNT(DISTINCT o.owner) {join} GROUP BY p.name HAVING COUNT(DISTINCT o.owner)>1"),&[]).await?;
        rows(&mut client,&format!("SELECT p.name,COUNT(DISTINCT o.owner) {join} GROUP BY p.name HAVING COUNT(DISTINCT o.owner)=1 ORDER BY p.name"),&[&[Some("Alice"),Some("1")],&[Some("Bob"),Some("1")]]).await?;
        rows(&mut client,&format!("SELECT p.name,COUNT(CASE WHEN o.amount>10 THEN 1 END),COUNT(NULL) {join} GROUP BY p.name HAVING COUNT(*)>1"),&[&[Some("Alice"),Some("1"),Some("0")]]).await?;
        rows(&mut client,&format!("SELECT p.name,SUM(o.amount),AVG(o.amount),MIN(o.amount),MAX(o.amount) {join} GROUP BY p.name HAVING SUM(o.amount)>20 ORDER BY p.name"),&[&[Some("Alice"),Some("30"),Some("15.0"),Some("10"),Some("20")],&[Some("Bob"),Some("30"),Some("30.0"),Some("30"),Some("30")]]).await?;
        rows(&mut client,&format!("SELECT p.name,COUNT(*) {join} GROUP BY p.name HAVING COUNT(*) FILTER (WHERE o.amount>15)=1 ORDER BY p.name"),&[&[Some("Alice"),Some("2")],&[Some("Bob"),Some("1")]]).await?;
        rows(&mut client,&format!("SELECT LOWER(p.name) AS who,COUNT(*) {join} GROUP BY LOWER(p.name) HAVING COUNT(*)>1"),&[&[Some("alice"),Some("2")]]).await?;
        rows(
            &mut client,
            &format!("SELECT p.name AS x,COUNT(*) AS x {join} GROUP BY p.name HAVING COUNT(*)>1"),
            &[&[Some("Alice"), Some("2")]],
        )
        .await?;
        rows(&mut client,&format!("SELECT p.name,COUNT(*) {join} GROUP BY p.name HAVING SUM(o.amount)>0 ORDER BY p.name LIMIT 1 OFFSET 1"),&[&[Some("Bob"),Some("1")]]).await?;
        rows(
            &mut client,
            &format!("SELECT p.name,COUNT(*) {join} GROUP BY p.name HAVING SUM(o.amount)>40"),
            &[],
        )
        .await?;
        rows(&mut client,&format!("SELECT p.name,COUNT(*) {join} WHERE o.amount>15 GROUP BY p.name HAVING COUNT(*)=1 ORDER BY p.name"),&[&[Some("Alice"),Some("1")],&[Some("Bob"),Some("1")]]).await?;
        rows(
            &mut client,
            &format!(
                "SELECT p.name,COUNT(*) {join} WHERE p.name LIKE 'A%' GROUP BY p.name HAVING COUNT(*)>0"
            ),
            &[&[Some("Alice"), Some("2")]],
        )
        .await?;
        // A condition the reads cannot decide is applied to the joined rows,
        // together with one they can.
        for (condition, expected) in [
            ("o.amount IS NULL", vec!["Cara"]),
            ("o.amount IS NULL OR o.amount > 25", vec!["Bob", "Cara"]),
            ("NOT (o.amount > 15)", vec!["Alice"]),
            ("o.amount > 5 AND p.name LIKE '_ob'", vec!["Bob"]),
            ("p.name = 'Bob' AND o.amount > 5", vec!["Bob"]),
            ("p.name LIKE o.owner", vec![]),
        ] {
            let response = query(
                &mut client,
                &format!(
                    "SELECT p.name {join} WHERE {condition} GROUP BY p.name HAVING COUNT(*)>0 ORDER BY 1"
                ),
            )
            .await?;
            assert!(response.error.is_none(), "{condition}: {response:?}");
            let names: Vec<_> = response
                .rows
                .iter()
                .filter_map(|row| row[0].as_deref())
                .collect();
            assert_eq!(names, expected, "{condition}");
        }
        // A clause no plan applies is refused with or without parentheses.
        for (clause, name) in [("FETCH FIRST 1 ROW ONLY", "FETCH"), ("FOR UPDATE", "FOR")] {
            let grouped = format!("SELECT p.name {join} GROUP BY p.name HAVING COUNT(*)>0");
            for text in [
                format!("{grouped} {clause}"),
                format!("({grouped} {clause})"),
                format!("({grouped}) {clause}"),
            ] {
                let response = query(&mut client, &text).await?;
                let message = format!("unsupported SQL: {name} is not supported in HAVING queries");
                assert_eq!(response.error, Some(("42601".into(), message)), "{text}");
            }
        }
        // Names resolve as in any other join: folded aliases and base names.
        rows(
            &mut client,
            "SELECT P.name, COUNT(*) FROM Persons P INNER JOIN Orders ON P.id = Orders.owner \
             GROUP BY p.name HAVING MAX(Orders.amount) = 20",
            &[&[Some("Alice"), Some("2")]],
        )
        .await?;
        for (text, code, message) in [
            (
                format!("SELECT q.name {join} GROUP BY p.name HAVING COUNT(*)>0"),
                "42P01",
                "missing FROM-clause entry for table \"q\"",
            ),
            (
                format!("SELECT p.name {join} GROUP BY p.nope HAVING COUNT(*)>0 LIMIT 0"),
                "42703",
                "column \"p.nope\" does not exist",
            ),
        ] {
            let response = query(&mut client, &text).await?;
            assert_eq!(
                response.error,
                Some((code.into(), message.into())),
                "{text}"
            );
        }
        let response = query(
            &mut client,
            &format!("SELECT p.name,COUNT(*) {join} GROUP BY p.name HAVING COUNT(*) OVER ()>1"),
        )
        .await?;
        assert_eq!(
            response.error,
            Some((
                "42601".into(),
                "unsupported SQL: aggregate window functions are not supported in HAVING queries"
                    .into()
            ))
        );
        assert_eq!(response.kinds, b"EZ");
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.postgres.group.join.having")]
fn grouped_joins_keep_count_and_group_identity() {
    testo::action::execute::<State, Joined, Joined>(
        State::default(),
        &[ActionInstance::Sync(Joined)],
    );
}
