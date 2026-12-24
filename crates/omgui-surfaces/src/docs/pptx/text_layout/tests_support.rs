use super::*;

use super::super::text::{default_body, paragraph_props, run_props};

pub fn props(size: f32) -> RunProps {
    run_props(size, "Liberation Sans".into(), Color([0, 0, 0, 255]))
}

pub fn body(paragraphs: &[&str]) -> TextBody {
    TextBody {
        body: BodyProps { insets: (0.0, 0.0, 0.0, 0.0), ..default_body() },
        paragraphs: paragraphs
            .iter()
            .map(|text| Paragraph {
                props: paragraph_props(0),
                runs: vec![Run { text: (*text).into(), kind: RunKind::Text, props: props(20.0) }],
                end: props(20.0),
                bullet: None,
            })
            .collect(),
        rect: None,
    }
}
