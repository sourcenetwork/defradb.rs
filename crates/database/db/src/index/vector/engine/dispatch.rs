//! Dispatch over the configured algorithm.
//!
//! An enum rather than `Box<dyn VectorIndexEngine>`: the trait's default
//! `insert` and `search_where` methods are generic over the element width so
//! callers pass `&[E]` without boxing the engine, and each variant stays inline
//! without a heap allocation.

use super::ann::{Admit, EngineKind, Neighbor, VectorIndexEngine};
use super::diskann::DiskAnn;
use super::flat::Flat;
use super::hnsw::Hnsw;
use super::ivf::flat::IvfFlat;
use super::ivf::pq::IvfPq;
use super::ssg::Ssg;
use crate::index::error::Result;
use crate::index::vector::store::{NodeId, VectorNodeStore};
use defra_core::vector::Metric;

#[derive(Debug)]
pub enum Engine<S> {
    Hnsw(Hnsw<S>),
    Flat(Flat<S>),
    IvfPq(IvfPq<S>),
    IvfFlat(IvfFlat<S>),
    Ssg(Ssg<S>),
    DiskAnn(DiskAnn<S>),
}

macro_rules! dispatch {
    ($self:ident, $engine:ident => $call:expr) => {
        match $self {
            Engine::Hnsw($engine) => $call,
            Engine::Flat($engine) => $call,
            Engine::IvfPq($engine) => $call,
            Engine::IvfFlat($engine) => $call,
            Engine::Ssg($engine) => $call,
            Engine::DiskAnn($engine) => $call,
        }
    };
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl<S> VectorIndexEngine for Engine<S>
where
    S: VectorNodeStore,
{
    fn kind(&self) -> EngineKind {
        dispatch!(self, e => e.kind())
    }

    fn metric(&self) -> Metric {
        dispatch!(self, e => e.metric())
    }

    async fn insert_prepared(&mut self, id: NodeId, vector: Vec<f32>) -> Result<()> {
        dispatch!(self, e => e.insert_prepared(id, vector).await)
    }

    async fn delete(&mut self, id: NodeId) -> Result<bool> {
        dispatch!(self, e => e.delete(id).await)
    }

    async fn should_build(&self) -> Result<bool> {
        dispatch!(self, e => e.should_build().await)
    }

    async fn should_build_inline(&self) -> Result<bool> {
        dispatch!(self, e => e.should_build_inline().await)
    }

    async fn build(&mut self) -> Result<()> {
        // Method resolution prefers IvfPq's, IvfFlat's and Ssg's own inherent
        // `build`, which return their kind's report, over this trait method;
        // `map` discards it uniformly across every arm rather than the macro
        // having to special-case the kinds that build something.
        dispatch!(self, e => e.build().await.map(|_| ()))
    }

    async fn search_prepared(
        &self,
        query: &[f32],
        k: usize,
        effort: Option<usize>,
        admit: &dyn Admit,
    ) -> Result<Vec<Neighbor>> {
        dispatch!(self, e => e.search_prepared(query, k, effort, admit).await)
    }

    async fn search_prepared_with_pending(
        &self,
        query: &[f32],
        k: usize,
        effort: Option<usize>,
        admit: &dyn Admit,
        include_pending: bool,
    ) -> Result<(Vec<Neighbor>, bool)> {
        dispatch!(self, e => e.search_prepared_with_pending(query, k, effort, admit, include_pending).await)
    }
}
