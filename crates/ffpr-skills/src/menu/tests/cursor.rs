//! Unit tests ported from `test/skills/menu/cursor.test.ts`.

use std::convert::Infallible;
use std::sync::Mutex;

use crate::menu::cursor::{pick, steer};

#[test]
fn pick_matches_an_exact_name_before_a_contained_one() {
    let names = ["测试短剑", "测试长剑", "测试盾"];
    assert_eq!(pick(&names, "测试长剑"), Some(1));
    assert_eq!(pick(&names, "长剑"), Some(1));
    assert_eq!(pick(&names, "测试"), Some(0));
    assert_eq!(pick(&names, "没有的东西"), None);
    assert_eq!(pick(&[None, None, Some("测试盾")], "测试盾"), Some(2));
}

struct FakeMenu {
    at: i64,
    pressed: Vec<String>,
    count: i64,
    columns: i64,
    keys: Vec<&'static str>,
}

impl FakeMenu {
    fn new(count: i64, columns: i64, keys: &[&'static str]) -> Self {
        Self {
            at: 0,
            pressed: Vec::new(),
            count,
            columns,
            keys: keys.to_vec(),
        }
    }

    fn press(&mut self, key: &str) {
        self.pressed.push(key.to_owned());
        if !self.keys.contains(&key) {
            return;
        }
        let step = match key {
            "Down" => self.columns,
            "Up" => -self.columns,
            "Right" => 1,
            "Left" => -1,
            _ => 0,
        };
        // Match JS `(this.at + step) % this.count` (remainder, not Euclidean mod).
        self.at = (self.at + step) % self.count;
    }
}

#[tokio::test]
async fn steer_walks_a_one_column_list_with_down_and_up() {
    let menu = Mutex::new(FakeMenu::new(6, 1, &["Down", "Up"]));
    let ok = steer(
        || async { Ok::<_, Infallible>(Some(menu.lock().expect("lock").at)) },
        |key| async {
            menu.lock().expect("lock").press(key);
            Ok::<_, Infallible>(())
        },
        4,
        None,
    )
    .await
    .expect("steer");
    let guard = menu.lock().expect("lock");
    assert!(ok);
    assert_eq!(guard.at, 4);
    assert_eq!(guard.pressed, vec!["Down", "Down", "Down", "Down"]);
}

#[tokio::test]
async fn steer_switches_to_right_when_down_overshoots_a_two_column_grid() {
    let menu = Mutex::new(FakeMenu::new(8, 2, &["Down", "Up", "Right", "Left"]));
    let ok = steer(
        || async { Ok::<_, Infallible>(Some(menu.lock().expect("lock").at)) },
        |key| async {
            menu.lock().expect("lock").press(key);
            Ok::<_, Infallible>(())
        },
        3,
        None,
    )
    .await
    .expect("steer");
    let guard = menu.lock().expect("lock");
    assert!(ok);
    assert_eq!(guard.at, 3);
    assert_eq!(guard.pressed, vec!["Down", "Down", "Left"]);
}

#[tokio::test]
async fn steer_gives_up_when_the_cursor_cannot_be_read_or_stays_put_in_a_command_row() {
    let ok = steer(
        || async { Ok::<_, Infallible>(None) },
        |_| async { Ok::<_, Infallible>(()) },
        2,
        None,
    )
    .await
    .expect("steer");
    assert!(!ok);

    let at = Mutex::new(0_i64);
    let ok = steer(
        || async { Ok::<_, Infallible>(Some(*at.lock().expect("lock"))) },
        |_| async {
            *at.lock().expect("lock") = 0;
            Ok::<_, Infallible>(())
        },
        3,
        Some(8),
    )
    .await
    .expect("steer");
    assert!(!ok);
    assert_eq!(*at.lock().expect("lock"), 0);
}
