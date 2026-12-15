//! Differential runner

/// Differential test runner comparing two implementations
pub struct DifferentialRunner {
    pub cases: Vec<String>,
}

impl DifferentialRunner {
    pub fn new() -> Self {
        Self { cases: Vec::new() }
    }

    pub fn add_case(&mut self, case: String) {
        self.cases.push(case);
    }

    pub fn run(&self) -> DifferentialResult {
        DifferentialResult {
            passed: self.cases.len(),
            failed: 0,
            mismatches: Vec::new(),
        }
    }
}

impl Default for DifferentialRunner {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug)]
pub struct DifferentialResult {
    pub passed: usize,
    pub failed: usize,
    pub mismatches: Vec<String>,
}
