//! The RepoDNA analysis engine.
//!
//! The engine resolves an input (a directory, a Git URL, or an archive), runs the analysis
//! stages enabled by the configuration, and assembles a [`RepositoryDna`] artifact. Stages
//! that cannot run (for example Git history when Git is not installed) are recorded as
//! unavailable or skipped with a reason instead of failing the whole analysis.
//!
//! [`RepositoryDna`]: repodna_core::model::artifact::RepositoryDna

pub mod code;
pub mod deps;
pub mod error;
pub mod fingerprint;
pub mod history;
pub mod input;
pub mod insights;
pub mod pipeline;
pub mod progress;
pub mod scan;
pub mod structure;
pub mod timeline;

pub use error::EngineError;
pub use input::{FetchOptions, InputSpec, PreparedInput, prepare_input};
pub use pipeline::{
    AnalysisRequest, CargoDeclarationCapture, Extension, GraphColdReason, GraphInputIdentity,
    GraphInputObservation, analyze, analyze_with_cargo_capture, analyze_with_graph_input_capture,
};
pub use pipeline::{
    LocalArchitectureCapture, LocalArchitectureReferenceSession,
    analyze_with_local_architecture_capture, analyze_with_local_reference_session,
};
pub use progress::{Progress, ProgressEvent};
pub use repodna_dependencies::ManifestDeclaration;
pub use repodna_dependencies::{
    NpmPairAgreement, NpmPairCompetingCoverage, NpmPairCoverage, ObservedPairs,
};
pub use scan::AnalysisCache;
