//! Reference contract inventory

use std::collections::BTreeMap;

/// Trove command contract
#[derive(Debug, Clone)]
pub struct CommandContract {
    pub name: String,
    pub arity: i8,
    pub flags: Vec<String>,
    pub first_key: i8,
    pub last_key: i8,
    pub step: i8,
}

/// Contract inventory
#[derive(Debug, Default)]
pub struct ContractInventory {
    commands: BTreeMap<String, CommandContract>,
}

impl ContractInventory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, contract: CommandContract) {
        self.commands.insert(contract.name.clone(), contract);
    }

    pub fn get(&self, name: &str) -> Option<&CommandContract> {
        self.commands.get(name)
    }

    pub fn commands(&self) -> &BTreeMap<String, CommandContract> {
        &self.commands
    }
}
