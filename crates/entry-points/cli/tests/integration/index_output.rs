//! The CLI prints index descriptions in Go's field order, not alphabetically.
//!
//! `serde_json::Map` sorts keys, so printing the server's answer through a
//! `Value` put `Fields` before `Name` and reordered every nested object. These
//! tests pin the raw stdout of the binary against a canned server answering
//! with Go's create and listing bodies.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::time::{Duration, Instant};

/// Runs `defradb client index ...` against a loopback server that answers one
/// request with `body`, and returns the command's stdout.
fn client(args: &[&str], body: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let server = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(connection) => break connection,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("accept: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        let mut request = Vec::new();
        let mut buffer = [0u8; 1024];
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => request.extend_from_slice(&buffer[..read]),
            }
        }
        let head_end = request
            .windows(4)
            .position(|end| end == b"\r\n\r\n")
            .map_or(request.len(), |at| at + 4);
        let length = String::from_utf8_lossy(&request[..head_end])
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while request.len() < head_end + length {
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => request.extend_from_slice(&buffer[..read]),
            }
        }
        stream.write_all(response.as_bytes()).unwrap();
    });
    let root = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_defradb"))
        .arg("--rootdir")
        .arg(root.path())
        .args(["--no-keyring", "--no-telemetry"])
        .args(["--url", &address.to_string()])
        .args(["client", "index"])
        .args(args)
        .output()
        .expect("run defradb client index");
    server.join().unwrap();
    assert!(
        output.status.success(),
        "defradb client index {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf-8 stdout")
}

#[test]
#[mantra_macros::req_test("defra.index.cli.new-output")]
fn client_index_new_prints_gos_key_order() {
    for (args, served, expected) in [
        (
            vec!["new", "--collection", "Book", "--fields", "title"],
            r#"{"Unique":false,"KindDescription":{"Fields":[{"Descending":false,"Name":"title"}],"Unique":false},"Kind":0,"Fields":[{"Descending":false,"Name":"title"}],"ID":1,"Name":"Book_title_ASC"}"#,
            r#"{
  "Name": "Book_title_ASC",
  "ID": 1,
  "Fields": [
    {
      "Name": "title",
      "Descending": false
    }
  ],
  "Kind": 0,
  "KindDescription": {
    "Unique": false,
    "Fields": [
      {
        "Name": "title",
        "Descending": false
      }
    ]
  },
  "Unique": false
}"#,
        ),
        (
            vec![
                "new",
                "--collection",
                "Book",
                "--fields",
                "embedding",
                "--name",
                "by_embedding",
                "--vector",
                r#"{"Metric":"COSINE","Dimensions":3,"HNSW":{}}"#,
            ],
            r#"{"Unique":false,"KindDescription":{"HNSW":{"EfSearch":64,"M":16,"EfConstruction":128},"Dimensions":3,"Metric":"COSINE","Algorithm":"HNSW","Fields":["embedding"]},"Kind":1,"Fields":[{"Descending":false,"Name":"embedding"}],"ID":3,"Name":"by_embedding"}"#,
            r#"{
  "Name": "by_embedding",
  "ID": 3,
  "Fields": [
    {
      "Name": "embedding",
      "Descending": false
    }
  ],
  "Kind": 1,
  "KindDescription": {
    "Fields": [
      "embedding"
    ],
    "Algorithm": "HNSW",
    "Metric": "COSINE",
    "Dimensions": 3,
    "HNSW": {
      "M": 16,
      "EfConstruction": 128,
      "EfSearch": 64
    }
  },
  "Unique": false
}"#,
        ),
    ] {
        let printed = client(&args, served);
        assert_eq!(printed, format!("{expected}\n"), "{args:?}");
    }
}

#[test]
#[mantra_macros::req_test("defra.index.cli.new-output")]
fn client_index_list_prints_gos_key_order() {
    let served = r#"[{"Execution":{"Reason":"","Status":3,"Subject":"2","Action":0,"CollectionID":"bafy"},"Description":{"Unique":false,"KindDescription":{"Unique":false},"Kind":0,"Fields":[{"Descending":true,"Name":"year"}],"ID":2,"Name":"by_year"},"CollectionName":"Book"}]"#;
    let printed = client(&["list", "--collection", "Book"], served);
    assert_eq!(
        printed,
        r#"[
  {
    "CollectionName": "Book",
    "Description": {
      "Name": "by_year",
      "ID": 2,
      "Fields": [
        {
          "Name": "year",
          "Descending": true
        }
      ],
      "Kind": 0,
      "KindDescription": {
        "Unique": false
      },
      "Unique": false
    },
    "Execution": {
      "CollectionID": "bafy",
      "Action": 0,
      "Subject": "2",
      "Status": 3,
      "Reason": ""
    }
  }
]
"#
    );
}

#[test]
#[mantra_macros::req_test("defra.index.cli.new-output")]
fn client_index_list_without_collection_prints_gos_collection_map() {
    let served = r#"{"Book":[{"Execution":{"Reason":"","Status":3,"Subject":"2","Action":0,"CollectionID":"bafybook"},"Description":{"Unique":false,"KindDescription":{"Unique":false},"Kind":0,"Fields":[{"Descending":true,"Name":"year"}],"ID":2,"Name":"by_year"},"CollectionName":"Book"}],"Author":[{"Execution":{"Reason":"","Status":3,"Subject":"1","Action":0,"CollectionID":"bafyauthor"},"Description":{"Unique":true,"KindDescription":{"Unique":true},"Kind":0,"Fields":[{"Descending":false,"Name":"name"}],"ID":1,"Name":"Author_name_ASC"},"CollectionName":"Author"}]}"#;
    let printed = client(&["list"], served);
    assert_eq!(
        printed,
        r#"{
  "Author": [
    {
      "CollectionName": "Author",
      "Description": {
        "Name": "Author_name_ASC",
        "ID": 1,
        "Fields": [
          {
            "Name": "name",
            "Descending": false
          }
        ],
        "Kind": 0,
        "KindDescription": {
          "Unique": true
        },
        "Unique": true
      },
      "Execution": {
        "CollectionID": "bafyauthor",
        "Action": 0,
        "Subject": "1",
        "Status": 3,
        "Reason": ""
      }
    }
  ],
  "Book": [
    {
      "CollectionName": "Book",
      "Description": {
        "Name": "by_year",
        "ID": 2,
        "Fields": [
          {
            "Name": "year",
            "Descending": true
          }
        ],
        "Kind": 0,
        "KindDescription": {
          "Unique": false
        },
        "Unique": false
      },
      "Execution": {
        "CollectionID": "bafybook",
        "Action": 0,
        "Subject": "2",
        "Status": 3,
        "Reason": ""
      }
    }
  ]
}
"#
    );
}

#[test]
#[mantra_macros::req_test("defra.index.cli.new-refusals")]
fn client_index_new_refusal_echoes_the_error_prefix() {
    let root = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_defradb"))
        .arg("--rootdir")
        .arg(root.path())
        .args(["--no-keyring", "--no-telemetry", "--url", "127.0.0.1:1"])
        .args([
            "client",
            "index",
            "new",
            "--collection",
            "Book",
            "--fields",
            "title:BAD",
        ])
        .output()
        .expect("run defradb client index new");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr
            .lines()
            .any(|line| line == "Error: invalid order: expected ASC or DESC. Field: title:BAD"),
        "stderr:\n{stderr}"
    );
}
