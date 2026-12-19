use artifactdiff_core::ComparisonReport;

/// Serialize a [`ComparisonReport`] to deterministic JSON.
pub fn render_json(report: &ComparisonReport, pretty: bool) -> Result<String, serde_json::Error> {
    if pretty {
        serde_json::to_string_pretty(report)
    } else {
        serde_json::to_string(report)
    }
}

#[cfg(test)]
mod tests {
    use artifactdiff_core::{
        ArtifactPath, ArtifactRef, ComparisonReport, ComparisonStatus, DiffKind, DiffNode,
        FileKind, REPORT_SCHEMA_VERSION,
    };

    use super::*;

    #[test]
    fn json_round_trips_schema_fields() {
        let report = ComparisonReport {
            schema_version: REPORT_SCHEMA_VERSION,
            status: ComparisonStatus::Identical,
            complete: true,
            has_differences: false,
            left: ArtifactRef {
                display: "a".into(),
                raw_bytes_hex: "61".into(),
                kind: FileKind::Regular,
                size: Some(0),
            },
            right: ArtifactRef {
                display: "b".into(),
                raw_bytes_hex: "62".into(),
                kind: FileKind::Regular,
                size: Some(0),
            },
            diagnostics: vec![],
            root: DiffNode::new(ArtifactPath::root(), DiffKind::Identical),
            stats: None,
        };
        let encoded = render_json(&report, true).unwrap();
        let decoded: ComparisonReport = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, report);
        assert!(!encoded.contains("\"stats\""));
    }
}
