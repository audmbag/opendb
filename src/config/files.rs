use std::path::PathBuf;

use laravel::config::Section;

/// Where the file explorer may browse.
#[derive(Debug, Clone, Section)]
pub struct Files {
    /// The folder the explorer opens and never leaves: the user's home folder unless set, as tests do.
    #[env("OPENDB_FILES_ROOT")]
    pub root: Option<String>,
}

impl Files {
    pub fn root(&self) -> Option<PathBuf> {
        self.root.as_ref().map(PathBuf::from).or_else(std::env::home_dir)
    }
}
