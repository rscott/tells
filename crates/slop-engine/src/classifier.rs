//! Hook for an optional local classifier (for example an ONNX model).
//! Nothing implements it yet.

#[derive(Debug, Clone, Copy)]
pub struct ParagraphScore {
    /// 0.0 = human, 1.0 = machine generated.
    pub probability_ai: f32,
}

pub trait Classifier: Send + Sync {
    fn score(&self, paragraph: &str) -> ParagraphScore;
}
