//! Fault injector

use std::time::Duration;

/// Trait for fault simulation
pub trait FaultSimulator {
    fn inject(&mut self, fault: Fault);
    fn clear(&mut self);
    fn is_active(&self, fault: &Fault) -> bool;
}

/// Fault types
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    NetworkPartition { nodes: Vec<String> },
    NodeCrash { node: String },
    SlowNetwork { latency: Duration, nodes: Vec<String> },
    DiskFailure { node: String },
    ClockSkew { node: String, offset: Duration },
    PacketLoss { rate: u8, nodes: Vec<String> },
}

/// Basic fault injector
pub struct FaultInjector {
    active: Vec<Fault>,
}

impl FaultInjector {
    pub fn new() -> Self {
        Self { active: Vec::new() }
    }
}

impl FaultSimulator for FaultInjector {
    fn inject(&mut self, fault: Fault) {
        self.active.push(fault);
    }

    fn clear(&mut self) {
        self.active.clear();
    }

    fn is_active(&self, fault: &Fault) -> bool {
        self.active.contains(fault)
    }
}

impl Default for FaultInjector {
    fn default() -> Self {
        Self::new()
    }
}
