pub(crate) fn says(status: &serde_json::Value, line: &str) -> bool {
    status["status_line"]
        .as_str()
        .is_some_and(|l| l.starts_with(line))
}
