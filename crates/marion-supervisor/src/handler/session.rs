//! **Who each connection speaks for, and what that lets it call** — `session/hello` and the one
//! check every other call passes first.
//!
//! The socket is private to the operator's uid, but every process of that uid can `connect(2)` to
//! it, a node's own shell included. So the uid decides nothing here: a connection names its
//! principal once, with the operator's capability ([`crate::operator_key`]) or a node's own token,
//! and [`RegistryHandle::authorize`] holds every later call to what that principal may do. A
//! connection that has named nobody may call `session/hello` and nothing else — not even a read,
//! because a node's output can carry anything its model saw.
//!
//! A node may act about **itself and the nodes below it**: read itself and its subtree, attach to or
//! steer or end a descendant, spawn children and report a collected one as itself. Everything that
//! acts for the operator — a root, a resume, a quit, a doctor run, a permission answer — is the
//! operator's alone.
//!
//! **What a principal may read is one rule, [`ReadScope`]**, which [`RegistryHandle::authorize`]
//! hands every read path: the operator reads everything; a node reads itself and the nodes below
//! it. A list or an event stream leaves the rest out, and a direct read of a node outside the
//! subtree takes the very branch an unknown id takes, so the answer cannot say the node exists.
//! A node's writes — kill, cancel, steer, collected — resolve their target through the same
//! scope first, so they cannot say it either. Each method's own check still runs after this one
//! (a node's `caller` is re-proved there): this is the gate in front of it, not a replacement for
//! it.

use std::sync::atomic::Ordering;

use marion_core::AgentId;
use marion_core::proto::notify::Event;
use marion_core::proto::params::SessionHelloParams;
use marion_core::proto::result::{SessionHelloResult, SessionPrincipal};
use marion_core::proto::{Call, PROTOCOL_VERSION, ReplayPoint, RpcError};
use marion_core::registry::{Replay, ReplayedNode};
use marion_core::secret::Secret;

use super::steer::is_strict_ancestor;
use super::{RegistryHandle, lock, unminted_token};
use crate::serve::ConnId;

/// **What a connection's principal may read** — the one read rule, used by every read path:
/// `node/get`, `node/attach`, `tree/subscribe`'s snapshot and stream, `run/get`, a node's
/// `review_of`, and the target of every write a node may make ([`RegistryHandle::node_acts_on`]).
/// Those writes are then held to the nodes below the caller by their own checks
/// ([`RegistryHandle::authorize_descendant`]); both stand on [`is_strict_ancestor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ReadScope {
    /// The operator: the whole tree.
    Everything,
    /// A node: itself and its descendants, nothing beside or above it.
    Subtree(AgentId),
}

impl ReadScope {
    /// Whether node `id` is this principal's to read.
    pub(super) fn sees(&self, tree: &Replay, id: &AgentId) -> bool {
        match self {
            ReadScope::Everything => true,
            ReadScope::Subtree(me) => id == me || is_strict_ancestor(tree, me, id),
        }
    }

    /// Node `id`, where this principal may read it; `None` exactly as for an id the journal has
    /// never recorded, so a refusal built on it cannot tell the two apart.
    pub(super) fn node<'t>(&self, tree: &'t Replay, id: &AgentId) -> Option<&'t ReplayedNode> {
        tree.get(id).filter(|_| self.sees(tree, id))
    }

    /// **The one answer for an id [`Self::node`] found nothing for**, `NotFound` on the id, read
    /// or write alike; `then` is what the verb therefore did not do (", so there is nothing to
    /// end"). The operator's sentence says how far the registry has read (`records`); a node's
    /// says nothing about the journal, whose length counts every node's activity, and is the same
    /// for an unknown id as for a node outside its subtree.
    pub(super) fn unknown(&self, id: &AgentId, records: u64, then: &str) -> RpcError {
        match self {
            ReadScope::Everything => RpcError::not_found(
                &id.0,
                format!(
                    "this project's journal records no node `{}`{then}. The registry is current \
                     as of {records} records read; a node another process is starting appears \
                     here once its spawn is journaled. Check the id with `marion ls`.",
                    id.0
                ),
                "§3.2",
            ),
            ReadScope::Subtree(_) => RpcError::not_found(
                &id.0,
                format!(
                    "there is no node `{}` in this node's subtree{then}. A node reads and acts on \
                     itself and the nodes below it.",
                    id.0
                ),
                "§3.2, §5.4",
            ),
        }
    }

    /// The journal position a `tree/subscribe` snapshot is as of, as this principal is told it:
    /// the operator, the journal's own; a node, the zero point. The journal's record count and
    /// last source sequence measure every node's activity, and a node may know only its
    /// subtree's. Nothing on the wire resumes from this point — the snapshot-to-stream seam is
    /// kept on the server, under one lock — so the zero point costs a node nothing it could use.
    pub(super) fn read_point(&self, journal: ReplayPoint) -> ReplayPoint {
        match self {
            ReadScope::Everything => journal,
            ReadScope::Subtree(_) => ReplayPoint {
                records: 0,
                src_seq: None,
            },
        }
    }

    /// Whether `event` may be sent to a subscriber with this scope. An event about a node goes
    /// where that node may be read; the supervisor's own exit goes to everyone; a desktop notice,
    /// which may name any node, only to the operator.
    pub(super) fn sees_event(&self, tree: &Replay, event: &Event) -> bool {
        let about = match event {
            Event::NodeAdded { node, .. } => &node.agent_id,
            Event::NodeState { agent_id, .. }
            | Event::NodeEvent { agent_id, .. }
            | Event::PermissionRequest { agent_id, .. }
            | Event::ElicitationRequest { agent_id, .. } => agent_id,
            Event::NodePaneFrame(frame) => &frame.agent_id,
            Event::SupervisorExiting { .. } => return true,
            Event::NotifyNotice { .. } => return *self == ReadScope::Everything,
        };
        self.sees(tree, about)
    }
}

/// What one foreign peer's hello journals ([`RegistryHandle::foreign_record`]).
enum ForeignRecord {
    /// Its own record.
    Journal,
    /// Its own record, saying the node's cap is met and nothing further will be journaled.
    Cap,
    /// Nothing: already journaled, or past the cap.
    Nothing,
}

impl RegistryHandle {
    /// `session/hello`: bind `conn` to the principal it proves, once.
    pub(super) fn session_hello(
        &self,
        conn: ConnId,
        p: &SessionHelloParams,
        out: &crate::serve::Outbound,
    ) -> Result<SessionHelloResult, RpcError> {
        let peer_pid = out.peer_pid();
        if lock(&self.shared).principals.contains_key(&conn) {
            return Err(RpcError::refused(
                "session/hello",
                "this connection already said who it speaks for, and says it once: a connection \
                 that could change principal mid-stream would carry one principal's subscriptions \
                 and attachments into another's. Open a new connection to speak for someone else.",
                "§2",
            ));
        }
        if let Some(theirs) = p.protocol.filter(|v| *v != PROTOCOL_VERSION) {
            return Err(RpcError::protocol_mismatch(theirs));
        }
        let principal = match (&p.operator, &p.node) {
            (Some(key), None) => self.prove_operator_from(peer_pid, key)?,
            (None, Some(caller)) => match self.authenticate(caller) {
                Some(_) => {
                    self.bind_to_tree(&caller.agent_id, out)?;
                    SessionPrincipal::Node(caller.agent_id.clone())
                }
                None => return Err(unminted_token(&caller.agent_id)),
            },
            _ => {
                return Err(RpcError::refused(
                    "session/hello",
                    "a hello names exactly one principal: `operator` with the key in the state \
                     root's operator.key, or `node` with a node's own agent_id and token.",
                    "§2",
                ));
            }
        };
        lock(&self.shared)
            .principals
            .insert(conn, principal.clone());
        Ok(SessionHelloResult {
            principal,
            protocol: Some(PROTOCOL_VERSION),
        })
    }

    /// **Whether process `peer_pid`, presenting `key`, speaks for the operator**: the key in this
    /// state root, from outside every live node's process tree. Every surface that admits the
    /// operator asks here — `session/hello` and the native socket's `Issue` alike.
    pub(crate) fn prove_operator_from(
        &self,
        peer_pid: Option<u32>,
        key: &Secret,
    ) -> Result<SessionPrincipal, RpcError> {
        self.refuse_from_below_a_node(peer_pid)?;
        self.prove_operator(key)
    }

    /// **Defense in depth for a key at rest**: the operator's key is refused from any process
    /// whose parent chain or process group reaches a live node, since that is where a node's shell
    /// that read the file would present it from. An unread peer pid skips this — the key is still
    /// required.
    fn refuse_from_below_a_node(&self, peer_pid: Option<u32>) -> Result<(), RpcError> {
        let Some(pid) = peer_pid.and_then(|p| i32::try_from(p).ok()) else {
            return Ok(());
        };
        let live: Vec<(AgentId, Option<i32>, Option<i32>)> = lock(&self.nodes)
            .iter()
            .filter(|(_, n)| n.running())
            .map(|(id, n)| (id.clone(), n.pid(), n.pgid()))
            .collect();
        let above = live.iter().find(|(_, pid_of, pgid_of)| {
            let pids: Vec<i32> = pid_of.iter().copied().collect();
            let groups: Vec<i32> = pgid_of.iter().copied().collect();
            crate::procid::descends_from(pid, &pids, &groups, crate::procid::lineage)
        });
        match above {
            None => Ok(()),
            Some((node, _, _)) => Err(RpcError::refused(
                "operator",
                format!(
                    "this connection comes from process {pid}, which runs inside node `{}`'s \
                     process tree, and a node never speaks for the operator — even holding the \
                     operator's key. A node acts through its own bridge, as itself; run marion \
                     from your own terminal to act as the operator.",
                    node.0
                ),
                "§2, §5.4",
            )),
        }
    }

    /// **A node's token is good only from inside that node's process tree** ([`crate::peer_tree`]):
    /// the first live node root above the connecting process must be `me`'s. A miss is journaled
    /// ([`marion_core::journal::RecordKind::ForeignPeer`]) once per peer, said on the supervisor's
    /// log every time, and
    /// refused while [`super::PEER_BINDING_ENFORCED`] is on.
    fn bind_to_tree(&self, me: &AgentId, out: &crate::serve::Outbound) -> Result<(), RpcError> {
        let why = match out.accepted() {
            None => "the kernel did not name the connecting process".to_string(),
            Some(peer) => {
                self.await_root_pid(me);
                let roots: Vec<(crate::peer_tree::Root, AgentId)> = lock(&self.nodes)
                    .iter()
                    .filter(|(_, n)| n.running())
                    .filter_map(|(id, n)| n.tree_root().map(|root| (root, id.clone())))
                    .collect();
                let supervisor = std::process::id() as i32;
                match peer.root_of(&roots, supervisor) {
                    Ok(found) if &found == me => return Ok(()),
                    Ok(found) => format!(
                        "process {} is in node `{}`'s process tree, not node `{}`'s",
                        peer.pid(),
                        found.0,
                        me.0
                    ),
                    Err(why) => why,
                }
            }
        };
        let refused = self.peer_binding_enforced.load(Ordering::SeqCst);
        let journal = self.foreign_record(me, (out.peer_pid(), refused));
        eprintln!(
            "marion-supervisor: node `{}`'s token was presented from outside its process tree \
             ({why}){}{}",
            me.0,
            if refused {
                "; refused"
            } else {
                "; let through while the check only records"
            },
            match journal {
                ForeignRecord::Journal | ForeignRecord::Cap => "",
                ForeignRecord::Nothing => "; not journaled again",
            }
        );
        match journal {
            ForeignRecord::Journal => self.journal_foreign(me, out.peer_pid(), &why, refused),
            ForeignRecord::Cap => self.journal_foreign(
                me,
                out.peer_pid(),
                &format!(
                    "{why}; this is the last foreign peer journaled for this node, whose journal \
                     already holds {} — further foreign attempts are said on the supervisor's log \
                     only",
                    super::MAX_FOREIGN_PEERS
                ),
                refused,
            ),
            ForeignRecord::Nothing => {}
        }
        if !refused {
            return Ok(());
        }
        Err(RpcError::refused(
            "session/hello",
            format!(
                "node `{}`'s token was presented from a process outside that node's process tree \
                 ({why}). A node's token works only from below the process marion launched for it, \
                 so one read by another process grants nothing; the attempt is journaled.",
                me.0
            ),
            "§5.4",
        ))
    }

    /// What `peer`'s hello writes to the journal for `me` ([`RegistryHandle::foreign_seen`]): a
    /// record the first time it is seen, within [`super::MAX_FOREIGN_PEERS`] of them; once the cap
    /// is met, one more record saying so; then nothing.
    fn foreign_record(&self, me: &AgentId, peer: super::ForeignKey) -> ForeignRecord {
        let mut seen = lock(&self.foreign_seen);
        let mine = seen.entry(me.clone()).or_default();
        if mine.contains(&peer) || mine.len() > super::MAX_FOREIGN_PEERS {
            return ForeignRecord::Nothing;
        }
        // The peer that meets the cap is kept too, so the set's one entry past the cap is what
        // says "the cap was journaled" and the next new peer writes nothing.
        let at_cap = mine.len() == super::MAX_FOREIGN_PEERS;
        mine.insert(peer);
        if at_cap {
            ForeignRecord::Cap
        } else {
            ForeignRecord::Journal
        }
    }

    fn journal_foreign(&self, me: &AgentId, peer_pid: Option<u32>, why: &str, refused: bool) {
        let record =
            marion_core::journal::RecordKind::ForeignPeer(marion_core::journal::ForeignPeer {
                agent_id: me.clone(),
                peer_pid,
                why: why.to_string(),
                refused,
            });
        if let Err(e) = self.journal_now(record) {
            eprintln!("marion-supervisor: could not journal that foreign peer: {e}");
        }
    }

    /// The window between a node's process existing and its pid being recorded is one journal
    /// write wide ([`RegistryHandle::mark_started`]); a bridge fast enough to say hello inside it
    /// waits on [`RegistryHandle::rooted`], bounded, rather than being refused for marion's own lag.
    fn await_root_pid(&self, me: &AgentId) {
        const BOUND: std::time::Duration = std::time::Duration::from_secs(2);
        let nodes = lock(&self.nodes);
        let waited = self.rooted.wait_timeout_while(nodes, BOUND, |nodes| {
            nodes
                .get(me)
                .is_some_and(|n| n.running() && n.tree_root().is_none())
        });
        drop(waited.unwrap_or_else(|e| e.into_inner()));
    }

    fn prove_operator(&self, key: &Secret) -> Result<SessionPrincipal, RpcError> {
        match &self.operator_key {
            // `Secret`'s equality is constant-time, so a guess learns nothing from how long the
            // refusal took.
            Ok(ours) if ours == key => Ok(SessionPrincipal::Operator),
            Ok(_) => Err(RpcError::refused(
                "operator",
                "this is not the operator key in this supervisor's state root, so the connection \
                 speaks for nobody. marion's own clients read it from <state>/operator.key.",
                "§2",
            )),
            Err(why) => Err(RpcError::refused(
                "operator",
                format!(
                    "this supervisor holds no operator key, so no connection can speak for the operator: {why}"
                ),
                "§2",
            )),
        }
    }

    /// **The gate every call but `session/hello` passes first.** `Ok` means `conn`'s principal may
    /// make `call`, and carries what that principal may read; the method's own checks still follow.
    pub(super) fn authorize(&self, conn: ConnId, call: &Call) -> Result<ReadScope, RpcError> {
        let principal = lock(&self.shared).principals.get(&conn).cloned();
        match principal {
            None => Err(RpcError::refused(
                call.method().as_str(),
                "this connection has not said who it speaks for. Its first call must be \
                 `session/hello`, with the operator's key or a node's own token; the uid on the \
                 socket is shared by every process the operator runs and proves nothing.",
                "§2",
            )),
            Some(SessionPrincipal::Operator) => Ok(ReadScope::Everything),
            Some(SessionPrincipal::Node(me)) => {
                self.node_may(&me, call)?;
                Ok(ReadScope::Subtree(me))
            }
        }
    }

    /// What node `me` may call: about itself and the nodes below it, never for the operator.
    fn node_may(&self, me: &AgentId, call: &Call) -> Result<(), RpcError> {
        let as_itself = |caller: Option<&AgentId>| match caller {
            Some(c) if c == me => Ok(()),
            Some(_) => Err(RpcError::refused(
                "caller",
                "a node's connection may name only that node as `caller`.",
                "§5.4",
            )),
            None => Err(operator_only(call)),
        };
        match call {
            // Reads: let through, and held to the node's subtree by the [`ReadScope`] this gate
            // returns, where each answer is built — so a node outside it reads as one that does
            // not exist, rather than as one refused here by name.
            Call::TreeSubscribe(_)
            | Call::NodeGet(_)
            | Call::NodeAttach(_)
            | Call::NodeDetach(_)
            | Call::RunGet(_) => Ok(()),
            // Writes: the target is resolved through the same scope, here, before the method's
            // own checks — so a node outside the subtree is answered as an unknown id, whichever
            // later check (token, ancestry, parenthood) would have refused it.
            Call::NodeKill(p) => self.node_acts_on(me, &p.agent_id, "end"),
            Call::NodeCancel(p) => {
                as_itself(p.caller.as_ref().map(|c| &c.agent_id))?;
                self.node_acts_on(me, &p.agent_id, "cancel")
            }
            Call::NodeSteer(p) => {
                as_itself(p.caller.as_ref().map(|c| &c.agent_id))?;
                self.node_acts_on(me, &p.agent_id, "steer")
            }
            Call::NodeCollected(p) => {
                as_itself(Some(&p.caller.agent_id))?;
                self.node_acts_on(me, &p.agent_id, "collect")
            }
            Call::AgentSpawn(p) => as_itself(p.caller.as_ref().map(|c| &c.agent_id)),
            _ => Err(operator_only(call)),
        }
    }

    /// **Whether node `me` may `verb` node `target`**: one below it. A target outside `me`'s
    /// subtree gets [`ReadScope::unknown`], the answer an id the journal never recorded gets; only
    /// `me` itself, which it can see, is refused by name.
    fn node_acts_on(&self, me: &AgentId, target: &AgentId, verb: &str) -> Result<(), RpcError> {
        let scope = ReadScope::Subtree(me.clone());
        self.live.refresh();
        self.live.read(|r| match scope.node(r.tree(), target) {
            None => Err(scope.unknown(
                target,
                r.read_point().records,
                &format!(", so there is nothing to {verb}"),
            )),
            Some(_) if target == me => Err(RpcError::refused(
                "agent_id",
                format!(
                    "a node may {verb} only the nodes below it, and this is the node this \
                     connection speaks for."
                ),
                "§5.4",
            )),
            Some(_) => Ok(()),
        })
    }
}

#[cfg(test)]
impl RegistryHandle {
    /// Make `conn` the operator's, as marion's own clients do first. Idempotent, unlike the wire's
    /// hello, so a helper may call it before every call it makes.
    pub(super) fn hello_as_operator(&self, conn: ConnId) {
        lock(&self.shared)
            .principals
            .insert(conn, SessionPrincipal::Operator);
    }

    /// The operator's `session/hello`, for a test that speaks the wire itself.
    pub(super) fn operator_hello(&self) -> SessionHelloParams {
        SessionHelloParams {
            operator: Some(self.operator_key.clone().expect("a key")),
            node: None,
            protocol: None,
        }
    }
}

fn operator_only(call: &Call) -> RpcError {
    RpcError::refused(
        call.method().as_str(),
        format!(
            "`{}` acts for the operator, and this connection speaks for a node. A node may read and \
             act about itself and the nodes below it; starting a root, resuming, quitting \
             and answering for the operator are the operator's alone.",
            call.method().as_str()
        ),
        "§2, §5.4",
    )
}
