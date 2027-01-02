use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, run_session, sql, Response, Session, WireError};

/// A quoted SQL identifier holds any character; this one would end the
/// selection it is written into and start another.
const BAD: &str = "x } other { _docID";

/// A RETURNING item that, pasted into the mutation it follows, closes it and
/// adds a second one deleting every document of the table.
const INJECTED: &str = "_docID } delete_Users { _docID";

fn name_refusal(name: &str) -> String {
    format!(
        r#"unsupported SQL: Names must match /^[_a-zA-Z][_a-zA-Z0-9]*$/ but "{name}" does not."#
    )
}

/// `template` with `{b}` written as the quoted identifier `name`.
fn quoted(template: &str, name: &str) -> String {
    template.replace("{b}", &format!("\"{name}\""))
}

/// A statement the node was asked to run, how it answered and the names the
/// table held right after.
struct Outcome {
    sql: String,
    message: String,
    response: Response,
    users: Result<Vec<String>, WireError>,
}

struct Report {
    outcomes: Vec<Outcome>,
    control: Response,
    users: Result<Vec<String>, WireError>,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Identifiers;

impl Action for Identifiers {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let report = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        assert_eq!(report.outcomes.len(), 23);
        for outcome in report.outcomes {
            assert_error(outcome.response, &outcome.sql, "42601", &outcome.message);
            // Nothing the refused statement said ran: the one row is there,
            // and no statement added, changed or removed another.
            match outcome.users {
                Ok(users) => assert_eq!(users, ["Ada"], "{}", outcome.sql),
                Err(error) => panic!(
                    "{}: the table can no longer be read: {error:?}",
                    outcome.sql
                ),
            }
        }
        // A statement of valid names runs in the same session, so the
        // refusals above are of the names and not of the session.
        assert_eq!(report.control.unwrap().rows, [[Some("Eve".to_owned())]]);
        assert_eq!(report.users.unwrap(), ["Ada", "Eve"]);
    }
}

impl Session for Identifiers {
    type Output = Report;

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        sql(&mut client, "CREATE TABLE Users (name TEXT)").await?;
        sql(&mut client, "INSERT INTO Users (name) VALUES ('Ada')").await?;

        let mut statements = Vec::new();
        for template in [
            "SELECT {b} FROM Users",
            "SELECT name AS {b} FROM Users",
            "SELECT name FROM {b}",
            "SELECT name FROM Users WHERE {b} = 1",
            "SELECT name FROM Users ORDER BY {b}",
            "SELECT {b}, COUNT(*) FROM Users GROUP BY {b}",
            "SELECT {b}, COUNT(*) FROM Users GROUP BY name",
            "SELECT COUNT(u.{b}) FROM Users u JOIN Users v ON u.name = v.name",
            "SELECT CAST(({b}) AS TEXT), COUNT(*) FROM Users GROUP BY name",
            "SELECT u.name FROM Users u JOIN Users v ON u.name = v.name WHERE u.{b} = 1",
            "INSERT INTO Users (name) VALUES ('Eve') ON CONFLICT ({b}) DO NOTHING",
            "INSERT INTO {b} (name) VALUES ('Eve')",
            "INSERT INTO Users ({b}) VALUES ('Eve')",
            "UPDATE {b} SET name = 'Eve'",
            "UPDATE Users SET {b} = 'Eve'",
            "UPDATE Users SET name = 'Eve' WHERE {b} = 1",
            "DELETE FROM {b}",
            "DELETE FROM Users WHERE {b} = 1",
        ] {
            statements.push((quoted(template, BAD), name_refusal(BAD)));
        }
        for template in [
            "INSERT INTO Users (name) VALUES ('Eve') RETURNING {b}",
            "DELETE FROM Users RETURNING {b}",
        ] {
            statements.push((quoted(template, INJECTED), name_refusal(INJECTED)));
        }
        // A RETURNING item that is not a column is refused rather than
        // written into the request as it stands.
        for item in ["name || 'x'", "name AS n", "Users.name"] {
            statements.push((
                format!("DELETE FROM Users RETURNING {item}"),
                format!("unsupported SQL: unsupported RETURNING item: {item}"),
            ));
        }

        let mut outcomes = Vec::with_capacity(statements.len());
        for (statement, message) in statements {
            let response = sql(&mut client, &statement).await;
            if let Err(error @ WireError::Io(_)) = response {
                return Err(error);
            }
            outcomes.push(Outcome {
                sql: statement,
                message,
                response,
                users: users(&mut client).await,
            });
        }

        let control = sql(
            &mut client,
            "INSERT INTO Users (name) VALUES ('Eve') RETURNING name",
        )
        .await;
        let users = users(&mut client).await;
        Ok(Report {
            outcomes,
            control,
            users,
        })
    }
}

async fn users(client: &mut TcpStream) -> Result<Vec<String>, WireError> {
    let mut names = sql(client, "SELECT name FROM Users").await?.column();
    names.sort_unstable();
    Ok(names)
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.identifiers")]
fn a_statement_naming_something_that_is_not_a_graphql_name_is_refused_and_runs_nothing() {
    testo::action::execute::<State, Identifiers, Identifiers>(
        State::default(),
        &[ActionInstance::Sync(Identifiers)],
    );
}
