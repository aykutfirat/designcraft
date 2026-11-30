//! layout.frames tells whether a frame's fill is the colour of what is painted directly behind it
//! (a Paper fill on bare paper shows nothing), and says null when it cannot tell.
use designcraft_engine::Session;
use serde_json::{Value, json};

fn page() -> Session {
    let mut s = Session::new();
    s.execute("file.new", &json!({"width": 600, "height": 800, "facingPages": false})).unwrap();
    s
}

fn rect(s: &mut Session, r: [f64; 4], swatch: &str) -> u64 {
    let id = s.execute("frame.create", &json!({"rect": r})).unwrap()["id"].as_u64().unwrap();
    s.execute("object.fill", &json!({"ids": [id], "swatch": swatch})).unwrap();
    id
}

fn matches(s: &mut Session, id: u64) -> Value {
    s.execute("layout.frames", &json!({"ids": [id], "all": true})).unwrap()["frames"][0]["fill"]["matchesBehind"].clone()
}

#[test]
fn a_paper_fill_on_bare_paper_matches_and_a_black_one_does_not() {
    let mut s = page();
    let paper = rect(&mut s, [50.0, 50.0, 150.0, 150.0], "[Paper]");
    let black = rect(&mut s, [300.0, 50.0, 400.0, 150.0], "[Black]");
    assert_eq!(matches(&mut s, paper), json!(true));
    assert_eq!(matches(&mut s, black), json!(false));
}

#[test]
fn a_fill_over_a_covering_plain_rectangle_is_compared_with_that_rectangle() {
    let mut s = page();
    rect(&mut s, [0.0, 0.0, 300.0, 300.0], "[Black]");
    let paper = rect(&mut s, [50.0, 50.0, 150.0, 150.0], "[Paper]");
    let black = rect(&mut s, [160.0, 50.0, 260.0, 150.0], "[Black]");
    assert_eq!(matches(&mut s, paper), json!(false));
    assert_eq!(matches(&mut s, black), json!(true));
}

#[test]
fn a_fill_over_something_that_covers_part_of_it_cannot_be_told() {
    let mut s = page();
    rect(&mut s, [0.0, 0.0, 100.0, 300.0], "[Black]");
    let paper = rect(&mut s, [50.0, 50.0, 150.0, 150.0], "[Paper]");
    assert_eq!(matches(&mut s, paper), Value::Null);
}

#[test]
fn what_is_in_front_of_a_frame_does_not_count_as_behind_it() {
    let mut s = page();
    let paper = rect(&mut s, [50.0, 50.0, 150.0, 150.0], "[Paper]");
    rect(&mut s, [0.0, 0.0, 300.0, 300.0], "[Black]");
    assert_eq!(matches(&mut s, paper), json!(true));
}
