//! Identity graph: records grouped into person nodes. BTreeMaps keep iteration deterministic.

use crate::model::{Answer, Node, NodeId, Record, RecordId, SoftLink};
use crate::time::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Why a graph mutation was refused. The graph is unchanged when one is returned.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GraphError {
    #[error("no such node: {0:?}")]
    NoSuchNode(NodeId),
    #[error("none of the given nodes exist, so there is nothing to merge")]
    NothingToMerge,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Graph {
    records: BTreeMap<RecordId, Record>,
    nodes: BTreeMap<NodeId, Node>,
    record_node: BTreeMap<RecordId, NodeId>,
    next_node: u64,
}

impl Graph {
    fn fresh_node_id(&mut self) -> NodeId {
        // Zero-padded so lexicographic order matches creation order.
        let id = NodeId(format!("n{:010}", self.next_node));
        self.next_node += 1;
        id
    }

    /// Insert a record as a new single-record node. If the record id already
    /// exists, its data is replaced and its current node is returned.
    pub fn insert_record(&mut self, r: Record) -> NodeId {
        if let Some(n) = self.record_node.get(&r.id) {
            let n = n.clone();
            self.records.insert(r.id.clone(), r);
            return n;
        }
        let nid = self.fresh_node_id();
        let rid = r.id.clone();
        self.records.insert(rid.clone(), r);
        self.record_node.insert(rid.clone(), nid.clone());
        self.nodes.insert(
            nid.clone(),
            Node {
                id: nid.clone(),
                records: vec![rid],
                soft_links: vec![],
                answer: None,
            },
        );
        nid
    }

    pub fn node_of(&self, r: &RecordId) -> Option<&NodeId> {
        self.record_node.get(r)
    }

    /// Union the given nodes into the lowest-id one, which is returned.
    /// Unknown ids are ignored. The surviving node keeps its own answer, or
    /// else the first answer found among the merged nodes (in id order).
    /// Fails with `NothingToMerge`, leaving the graph untouched, if none of
    /// `nodes` exist in the graph.
    pub fn merge(&mut self, nodes: &[NodeId]) -> Result<NodeId, GraphError> {
        let ids: BTreeSet<&NodeId> = nodes
            .iter()
            .filter(|n| self.nodes.contains_key(*n))
            .collect();
        let Some(target) = ids.iter().next().map(|t| (*t).clone()) else {
            return Err(GraphError::NothingToMerge);
        };
        let others: Vec<NodeId> = ids.into_iter().filter(|n| **n != target).cloned().collect();
        for o in others {
            let Some(n) = self.nodes.remove(&o) else {
                continue;
            };
            for r in &n.records {
                self.record_node.insert(r.clone(), target.clone());
            }
            if let Some(t) = self.nodes.get_mut(&target) {
                t.records.extend(n.records);
                t.soft_links.extend(n.soft_links);
                if t.answer.is_none() {
                    t.answer = n.answer;
                }
            }
        }
        Ok(target)
    }

    /// Split a node into one node per record. The first record keeps the
    /// original node id and its answer; the others get fresh ids. Each soft
    /// link is kept intact (still referencing all its records) on the
    /// resulting node holding the link's first record still in the node being
    /// split; if none remain, it stays on the original-id node.
    /// Fails with `NoSuchNode` if the node does not exist.
    pub fn split(&mut self, node: &NodeId) -> Result<Vec<NodeId>, GraphError> {
        let n = self
            .nodes
            .remove(node)
            .ok_or_else(|| GraphError::NoSuchNode(node.clone()))?;
        let mut out = Vec::with_capacity(n.records.len());
        let mut links: Vec<Vec<SoftLink>> = vec![vec![]; n.records.len()];
        for l in n.soft_links {
            let idx = l
                .records
                .iter()
                .find_map(|lr| n.records.iter().position(|r| r == lr))
                .unwrap_or(0);
            if let Some(slot) = links.get_mut(idx) {
                slot.push(l);
            }
        }
        for (i, r) in n.records.into_iter().enumerate() {
            let (nid, answer) = if i == 0 {
                (node.clone(), n.answer.clone())
            } else {
                (self.fresh_node_id(), None)
            };
            self.record_node.insert(r.clone(), nid.clone());
            self.nodes.insert(
                nid.clone(),
                Node {
                    id: nid.clone(),
                    records: vec![r],
                    soft_links: links.get_mut(i).map(std::mem::take).unwrap_or_default(),
                    answer,
                },
            );
            out.push(nid);
        }
        Ok(out)
    }

    /// Fails with `NoSuchNode` if the node does not exist.
    pub fn add_soft_link(
        &mut self,
        node: &NodeId,
        records: Vec<RecordId>,
        at: Timestamp,
    ) -> Result<(), GraphError> {
        let n = self
            .nodes
            .get_mut(node)
            .ok_or_else(|| GraphError::NoSuchNode(node.clone()))?;
        n.soft_links.push(SoftLink { records, at });
        Ok(())
    }

    /// Remove a record; its node is dropped if it becomes empty. The record
    /// is also pruned from soft links, and links left with under two records are dropped.
    pub fn remove_record(&mut self, r: &RecordId) {
        self.records.remove(r);
        // Links may live on a node other than the record's own (after split).
        for n in self.nodes.values_mut() {
            for l in &mut n.soft_links {
                l.records.retain(|x| x != r);
            }
            n.soft_links.retain(|l| l.records.len() >= 2);
        }
        let Some(nid) = self.record_node.remove(r) else {
            return;
        };
        let Some(n) = self.nodes.get_mut(&nid) else {
            return;
        };
        n.records.retain(|x| x != r);
        if n.records.is_empty() {
            self.nodes.remove(&nid);
        }
    }

    /// Store or clear the user's frequency answer. No-op for an unknown node.
    pub fn set_answer(&mut self, node: &NodeId, answer: Option<Answer>) {
        if let Some(n) = self.nodes.get_mut(node) {
            n.answer = answer;
        }
    }

    /// Put a node back exactly as given (Undo) and map its records to it.
    /// Does not touch other nodes that may still list the same records.
    pub fn restore_node(&mut self, n: Node) {
        for r in &n.records {
            self.record_node.insert(r.clone(), n.id.clone());
        }
        self.nodes.insert(n.id.clone(), n);
    }

    /// Drop a node and the record mappings that point at it. Record data is kept.
    pub fn remove_node(&mut self, n: &NodeId) {
        let Some(node) = self.nodes.remove(n) else {
            return;
        };
        for r in node.records {
            if self.record_node.get(&r) == Some(n) {
                self.record_node.remove(&r);
            }
        }
    }

    /// Put a record's data back without creating a node (Undo, paired with `restore_node`).
    pub fn restore_record(&mut self, r: Record) {
        self.records.insert(r.id.clone(), r);
    }

    /// Every node, in id order.
    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    pub fn record(&self, r: &RecordId) -> Option<&Record> {
        self.records.get(r)
    }

    pub fn node(&self, n: &NodeId) -> Option<&Node> {
        self.nodes.get(n)
    }

    /// Every record in the graph, in id order.
    pub fn all_records(&self) -> impl Iterator<Item = &Record> {
        self.records.values()
    }

    pub fn records_of(&self, n: &NodeId) -> Vec<&Record> {
        self.nodes
            .get(n)
            .map(|n| {
                n.records
                    .iter()
                    .filter_map(|r| self.records.get(r))
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;
    use crate::time::Timestamp;

    fn rec(id: &str) -> Record {
        Record {
            id: RecordId(id.into()),
            source: Source::Network(Network::Instagram),
            native_id: id.into(),
            handle: None,
            display_name: None,
            phones: vec![],
            emails: vec![],
            photo_hash: None,
            default_avatar: false,
            is_group: false,
            account_created: None,
            following: None,
            followers: None,
            mutuals: 0,
            last_interaction: None,
            last_post: None,
            connected_since: None,
            edited_at: None,
            version: 0,
        }
    }

    #[test]
    fn merge_of_unknown_nodes_is_an_error() {
        let mut g = Graph::default();
        g.insert_record(rec("a"));
        let before = g.clone();
        assert_eq!(
            g.merge(&[NodeId("n9".into())]),
            Err(GraphError::NothingToMerge)
        );
        assert_eq!(g.merge(&[]), Err(GraphError::NothingToMerge));
        assert_eq!(g, before);
    }

    #[test]
    fn split_of_unknown_node_is_an_error() {
        let mut g = Graph::default();
        let before = g.clone();
        let missing = NodeId("n9".into());
        assert_eq!(g.split(&missing), Err(GraphError::NoSuchNode(missing)));
        assert_eq!(g, before);
    }

    #[test]
    fn soft_link_on_unknown_node_is_an_error() {
        let mut g = Graph::default();
        let before = g.clone();
        let missing = NodeId("n9".into());
        assert_eq!(
            g.add_soft_link(&missing, vec![], Timestamp(1)),
            Err(GraphError::NoSuchNode(missing))
        );
        assert_eq!(g, before);
    }

    #[test]
    fn insert_creates_single_record_node() {
        let mut g = Graph::default();
        let n = g.insert_record(rec("contacts:1"));
        assert_eq!(
            g.node(&n).unwrap().records,
            vec![RecordId("contacts:1".into())]
        );
        assert_eq!(g.node_of(&RecordId("contacts:1".into())), Some(&n));
    }
    #[test]
    fn merge_then_split_round_trips() {
        let mut g = Graph::default();
        let a = g.insert_record(rec("a"));
        let b = g.insert_record(rec("b"));
        let m = g.merge(&[a.clone(), b.clone()]).unwrap();
        assert_eq!(g.records_of(&m).len(), 2);
        let parts = g.split(&m).unwrap();
        assert_eq!(parts.len(), 2);
        assert!(parts.iter().all(|p| g.records_of(p).len() == 1));
    }
    #[test]
    fn soft_link_is_stored_on_node() {
        let mut g = Graph::default();
        let a = g.insert_record(rec("a"));
        let b = g.insert_record(rec("b"));
        let m = g.merge(&[a, b]).unwrap();
        g.add_soft_link(
            &m,
            vec![RecordId("a".into()), RecordId("b".into())],
            Timestamp(100),
        )
        .unwrap();
        assert_eq!(g.node(&m).unwrap().soft_links.len(), 1);
    }
    #[test]
    fn removing_last_record_drops_node() {
        let mut g = Graph::default();
        let a = g.insert_record(rec("a"));
        g.remove_record(&RecordId("a".into()));
        assert!(g.node(&a).is_none());
    }
    #[test]
    fn split_keeps_soft_links() {
        let mut g = Graph::default();
        let a = g.insert_record(rec("a"));
        let b = g.insert_record(rec("b"));
        let m = g.merge(&[a, b]).unwrap();
        let ids = vec![RecordId("a".into()), RecordId("b".into())];
        g.add_soft_link(&m, ids.clone(), Timestamp(100)).unwrap();
        let parts = g.split(&m).unwrap();
        let links: Vec<&SoftLink> = parts
            .iter()
            .flat_map(|p| g.node(p).unwrap().soft_links.iter())
            .collect();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].records, ids);
        assert_eq!(links[0].at, Timestamp(100));
    }
    #[test]
    fn merge_returns_lowest_input_id() {
        let mut g = Graph::default();
        let a = g.insert_record(rec("a"));
        let b = g.insert_record(rec("b"));
        let c = g.insert_record(rec("c"));
        let m = g.merge(&[c.clone(), b.clone(), a.clone()]).unwrap();
        assert_eq!(m, a.min(b).min(c));
        let parts = g.split(&m).unwrap();
        let mut ids: Vec<RecordId> = parts
            .iter()
            .flat_map(|p| g.node(p).unwrap().records.clone())
            .collect();
        ids.sort();
        assert_eq!(
            ids,
            vec![
                RecordId("a".into()),
                RecordId("b".into()),
                RecordId("c".into())
            ]
        );
    }
    #[test]
    fn remove_record_prunes_links_on_other_nodes() {
        let mut g = Graph::default();
        let a = g.insert_record(rec("a"));
        let b = g.insert_record(rec("b"));
        let m = g.merge(&[a, b]).unwrap();
        g.add_soft_link(
            &m,
            vec![RecordId("a".into()), RecordId("b".into())],
            Timestamp(100),
        )
        .unwrap();
        let parts = g.split(&m).unwrap();
        g.remove_record(&RecordId("b".into()));
        let b_id = RecordId("b".into());
        for p in &parts {
            if let Some(n) = g.node(p) {
                assert!(n.soft_links.iter().all(|l| !l.records.contains(&b_id)));
            }
        }
    }

    #[test]
    fn set_answer_stores_and_clears() {
        let mut g = Graph::default();
        let n = g.insert_record(rec("a"));
        let a = Answer {
            frequency: FrequencyAnswer::ThisWeek,
            channels: vec![],
            at: Timestamp(5),
        };
        g.set_answer(&n, Some(a.clone()));
        assert_eq!(g.node(&n).unwrap().answer, Some(a));
        g.set_answer(&n, None);
        assert_eq!(g.node(&n).unwrap().answer, None);
        g.set_answer(&NodeId("missing".into()), None);
    }

    #[test]
    fn restore_node_undoes_a_merge() {
        let mut g = Graph::default();
        let a = g.insert_record(rec("a"));
        let b = g.insert_record(rec("b"));
        let before = g.clone();
        let (na, nb) = (g.node(&a).unwrap().clone(), g.node(&b).unwrap().clone());
        g.merge(&[a, b]).unwrap();
        g.restore_node(na);
        g.restore_node(nb);
        assert_eq!(g, before);
    }

    #[test]
    fn remove_node_drops_only_its_own_mappings() {
        let mut g = Graph::default();
        let a = g.insert_record(rec("a"));
        let b = g.insert_record(rec("b"));
        g.remove_node(&a);
        assert!(g.node(&a).is_none());
        assert_eq!(g.node_of(&RecordId("a".into())), None);
        assert_eq!(g.node_of(&RecordId("b".into())), Some(&b));
        // The record's data stays.
        assert!(g.record(&RecordId("a".into())).is_some());
        g.remove_node(&NodeId("missing".into()));
    }

    #[test]
    fn restore_record_and_node_undo_a_removal() {
        let mut g = Graph::default();
        let a = g.insert_record(rec("a"));
        let before = g.clone();
        let (r, n) = (
            g.record(&RecordId("a".into())).unwrap().clone(),
            g.node(&a).unwrap().clone(),
        );
        g.remove_record(&r.id);
        g.restore_record(r);
        g.restore_node(n);
        assert_eq!(g, before);
    }

    #[test]
    fn nodes_iterates_in_id_order() {
        let mut g = Graph::default();
        let a = g.insert_record(rec("a"));
        let b = g.insert_record(rec("b"));
        let ids: Vec<NodeId> = g.nodes().map(|n| n.id.clone()).collect();
        assert_eq!(ids, vec![a, b]);
    }
}
