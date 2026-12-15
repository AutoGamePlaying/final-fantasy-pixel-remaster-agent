//! Reads and executes an already planned dialog choice. Matching by number or text is mechanical;
//! deciding which answer the plan wants belongs to runner, never to this skill or a model call.
//!
//! Corresponds to TypeScript `src/skills/story/choice.ts` (`docs/game-split.md` §2.3
//! `planChoiceOptions`/`planChoose` and §7 item 9).

use ffpr_io::GameIO;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::scene::{StoryChoice, choice_from_sample};
use super::{StoryError, read_sample, send_keys};

const CHOICE_GAP_MS: u64 = 250;
const CHOICE_CLOSE_TIMEOUT_MS: u64 = 5_000;
const CHOICE_POLL_MS: u64 = 200;

/// Planned option selector: either a zero-based index or a text match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ChoiceOption {
    Index(i64),
    Text(String),
}

impl From<i64> for ChoiceOption {
    fn from(index: i64) -> Self {
        Self::Index(index)
    }
}

impl From<&str> for ChoiceOption {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl From<String> for ChoiceOption {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<&ChoiceOption> for ChoiceOption {
    fn from(option: &ChoiceOption) -> Self {
        option.clone()
    }
}

/// Confirmed dialog choice returned by [`choose_option`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceResult {
    pub choice: StoryChoice,
    /// Zero-based option index that was confirmed.
    pub index: usize,
    pub option: String,
}

/// Reads the currently open choice window, if any.
pub async fn read_choice(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<Option<StoryChoice>, StoryError> {
    Ok(choice_from_sample(&read_sample(io, cancel).await?))
}

fn question_text(choice: &StoryChoice) -> String {
    let lines: Vec<&str> = choice
        .question
        .as_ref()
        .map(|question| {
            question
                .lines
                .iter()
                .map(String::as_str)
                .filter(|line| !line.trim().is_empty())
                .collect()
        })
        .unwrap_or_default();
    if lines.is_empty() {
        "没有读到问题文字".to_owned()
    } else {
        format!("问题「{}」", lines.join(" / "))
    }
}

fn options_text(choice: &StoryChoice) -> String {
    if choice.options.is_empty() {
        "(空)".to_owned()
    } else {
        choice.options.join("、")
    }
}

fn matching_index(choice: &StoryChoice, option: &ChoiceOption) -> Result<usize, StoryError> {
    match option {
        ChoiceOption::Index(raw) => {
            let max_index = choice.options.len().saturating_sub(1);
            let index = usize::try_from(*raw).ok();
            match index {
                Some(index) if index < choice.options.len() => Ok(index),
                _ => Err(StoryError::new(format!(
                    "选项号 {raw} 不在 0–{max_index} 之间;{};实际选项:{}",
                    question_text(choice),
                    options_text(choice)
                ))),
            }
        }
        ChoiceOption::Text(raw) => {
            let wanted = raw.trim();
            if wanted.is_empty() {
                return Err(StoryError::new("选项文字不能为空"));
            }
            if let Some(exact) = choice
                .options
                .iter()
                .position(|label| label.trim() == wanted)
            {
                return Ok(exact);
            }
            let matches: Vec<usize> = choice
                .options
                .iter()
                .enumerate()
                .filter_map(|(index, label)| {
                    let trimmed = label.trim();
                    (trimmed.contains(wanted) || wanted.contains(trimmed)).then_some(index)
                })
                .collect();
            if matches.len() == 1 {
                return Ok(matches[0]);
            }
            let reason = if matches.is_empty() {
                "没有匹配项"
            } else {
                "匹配到多项，不能猜"
            };
            Err(StoryError::new(format!(
                "选项「{wanted}」{reason};{};实际选项:{}",
                question_text(choice),
                options_text(choice)
            )))
        }
    }
}

async fn wait_until_closed(io: &dyn GameIO, cancel: &CancellationToken) -> Result<(), StoryError> {
    let deadline = io.now() + CHOICE_CLOSE_TIMEOUT_MS as f64;
    loop {
        let current = choice_from_sample(&read_sample(io, cancel).await?);
        let Some(current) = current else {
            return Ok(());
        };
        if io.now() >= deadline {
            return Err(StoryError::new(format!(
                "选择后选项窗口没有关闭;{};实际选项:{}",
                question_text(&current),
                options_text(&current)
            )));
        }
        io.sleep(CHOICE_POLL_MS, cancel).await?;
    }
}

/// Moves from the reported cursor to the requested zero-based option, confirms, and verifies closure.
pub async fn choose_option(
    io: &dyn GameIO,
    option: impl Into<ChoiceOption>,
    cancel: &CancellationToken,
) -> Result<ChoiceResult, StoryError> {
    let option = option.into();
    let Some(choice) = choice_from_sample(&read_sample(io, cancel).await?) else {
        return Err(StoryError::new("现在没有打开的选项"));
    };
    let index = matching_index(&choice, &option)?;
    // 11-12: failures include the visible question and options, not only a generic interruption.
    let cursor = choice.default_index.unwrap_or(0);
    let index_i64 = index as i64;
    let direction = if index_i64 >= cursor { "Down" } else { "Up" };
    let steps = usize::try_from(index_i64.abs_diff(cursor)).unwrap_or(0);
    let mut keys = Vec::with_capacity(steps + 1);
    for _ in 0..steps {
        keys.push(direction);
    }
    keys.push("Enter");
    let result = send_keys(io, &keys, CHOICE_GAP_MS, "game", cancel).await?;
    if !result.ok {
        return Err(StoryError::new(format!(
            "没选成:{};{};实际选项:{}",
            result.error.as_deref().unwrap_or("桥插件没有说明原因"),
            question_text(&choice),
            options_text(&choice)
        )));
    }
    wait_until_closed(io, cancel).await?;
    let confirmed_option = choice
        .options
        .get(index)
        .cloned()
        .unwrap_or_else(|| index.to_string());
    Ok(ChoiceResult {
        choice,
        index,
        option: confirmed_option,
    })
}

#[cfg(test)]
mod tests {
    use ffpr_io::GameIO;
    use tokio_util::sync::CancellationToken;

    use super::{choose_option, read_choice};
    use crate::story::ChoiceKind;
    use crate::testing::story::FakeStoryIO;

    fn open_choice(world: &FakeStoryIO) {
        world.edit(|s| {
            s.state = Some("Message".to_owned());
            s.dialog_open = true;
            s.lines = vec!["问题一".to_owned()];
            s.choice_open = true;
            s.choice_kind = ChoiceKind::Multiple;
            s.options = vec![
                "选项甲".to_owned(),
                "选项乙".to_owned(),
                "选项丙".to_owned(),
            ];
            s.labels = vec![
                "标签甲".to_owned(),
                "标签乙".to_owned(),
                "标签丙".to_owned(),
            ];
            s.cursor = Some(0);
        });
    }

    #[tokio::test]
    async fn read_choice_returns_option_text_default_cursor_and_visible_question() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        open_choice(&world);
        world.edit(|s| {
            s.cursor = Some(2);
        });
        let choice = read_choice(&world, &cancel)
            .await
            .expect("read_choice")
            .expect("choice present");
        assert_eq!(
            choice.options,
            vec![
                "选项甲".to_owned(),
                "选项乙".to_owned(),
                "选项丙".to_owned(),
            ]
        );
        assert_eq!(choice.default_index, Some(2));
        assert_eq!(
            choice.question.map(|q| q.lines),
            Some(vec!["问题一".to_owned()])
        );
    }

    #[tokio::test]
    async fn read_choice_falls_back_to_drawn_labels_for_a_system_prompt() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        open_choice(&world);
        world.edit(|s| {
            s.options.clear();
        });
        let choice = read_choice(&world, &cancel)
            .await
            .expect("read_choice")
            .expect("choice present");
        assert_eq!(
            choice.options,
            vec![
                "标签甲".to_owned(),
                "标签乙".to_owned(),
                "标签丙".to_owned(),
            ]
        );
    }

    #[tokio::test]
    async fn choose_option_accepts_a_zero_based_number_and_moves_down_from_the_cursor() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        open_choice(&world);
        let result = choose_option(&world, 2, &cancel)
            .await
            .expect("choose_option");
        assert_eq!(result.index, 2);
        assert_eq!(result.option, "选项丙");
        assert_eq!(
            world.keys(),
            vec![vec![
                "Down".to_owned(),
                "Down".to_owned(),
                "Enter".to_owned(),
            ]]
        );
        assert!(!world.state().choice_open);
    }

    #[tokio::test]
    async fn choose_option_accepts_exact_text_and_moves_up_from_the_default() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        open_choice(&world);
        world.edit(|s| {
            s.cursor = Some(2);
        });
        let result = choose_option(&world, "选项甲", &cancel)
            .await
            .expect("choose_option");
        assert_eq!(result.index, 0);
        assert_eq!(
            world.keys(),
            vec![vec!["Up".to_owned(), "Up".to_owned(), "Enter".to_owned()]]
        );
    }

    #[tokio::test]
    async fn choose_option_keeps_unambiguous_partial_text_matching() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        open_choice(&world);
        let result = choose_option(&world, "项乙", &cancel)
            .await
            .expect("choose_option");
        assert_eq!(result.index, 1);
        assert_eq!(
            world.keys(),
            vec![vec!["Down".to_owned(), "Enter".to_owned()]]
        );
    }

    #[tokio::test]
    async fn choose_option_rejects_ambiguous_text_with_the_actual_question_and_options() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        open_choice(&world);
        let err = choose_option(&world, "选项", &cancel)
            .await
            .expect_err("expected ambiguity error");
        let text = err.to_string();
        assert!(text.contains("匹配到多项"), "text: {text}");
        assert!(text.contains("问题「问题一」"), "text: {text}");
        assert!(text.contains("选项甲、选项乙、选项丙"), "text: {text}");
        assert!(world.keys().is_empty());
    }

    #[tokio::test]
    async fn choose_option_verifies_that_the_option_window_actually_closed() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        open_choice(&world);
        world.edit(|s| {
            s.choice_closes = false;
        });
        let err = choose_option(&world, 0, &cancel)
            .await
            .expect_err("expected close timeout error");
        assert!(err.to_string().contains("选项窗口没有关闭"), "err: {err}");
        assert_eq!(world.now(), 5_000.0);
    }

    #[tokio::test]
    async fn choose_option_refuses_to_press_when_no_choice_is_open() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        let err = choose_option(&world, 0, &cancel)
            .await
            .expect_err("expected no-choice error");
        assert!(err.to_string().contains("现在没有打开的选项"), "err: {err}");
        assert!(world.keys().is_empty());
    }

    #[tokio::test]
    async fn choose_option_rejects_out_of_range_index_and_empty_text() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        open_choice(&world);

        let err = choose_option(&world, -1, &cancel)
            .await
            .expect_err("expected out-of-range error");
        assert_eq!(
            err.to_string(),
            "选项号 -1 不在 0–2 之间;问题「问题一」;实际选项:选项甲、选项乙、选项丙"
        );

        let err = choose_option(&world, "   ", &cancel)
            .await
            .expect_err("expected blank text error");
        assert_eq!(err.to_string(), "选项文字不能为空");

        let err = choose_option(&world, "不存在", &cancel)
            .await
            .expect_err("expected missing match error");
        assert_eq!(
            err.to_string(),
            "选项「不存在」没有匹配项;问题「问题一」;实际选项:选项甲、选项乙、选项丙"
        );
    }
}
