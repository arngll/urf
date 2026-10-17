// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_that_is_not_there_has_no_status_and_an_empty_report() {
        let verdict = compare("/nonexistent/tool.sh", &serde_json::json!({}));
        assert_eq!(verdict.status, Some(127));
        assert_eq!(verdict.report, serde_json::Value::Null);
    }
}
