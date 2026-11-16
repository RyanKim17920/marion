//! **`node/land`**: the operator landing a finished node's branch onto a branch of theirs, with a
//! workflow `land` step's two modes and its refusals ([`crate::landing`]). marion never merges for
//! anyone: this is the operator's own call, made explicitly, and never a merge commit or a force.

use marion_core::contract::{AgentId, ExitStatus, TaskContract};
use marion_core::proto::params::NodeLandParams;
use marion_core::proto::result::NodeLandResult;
use marion_core::workflow::LandMode;

use super::{RegistryHandle, RpcError};
use crate::serve::Peer;

impl RegistryHandle {
    /// `node/land`: read the node's contract, refuse anything that did not pass its verification
    /// or whose branch has moved off the contract's commit, then name the branch (`branch`) or
    /// fast-forward `onto` to it (`ff`). The operator's alone, authorized as a root spawn is.
    pub(super) fn node_land(
        &self,
        p: &NodeLandParams,
        peer: Peer,
    ) -> Result<NodeLandResult, RpcError> {
        super::root_spawn_authorized(peer)?;
        let Some(env) = self.spawn_env.clone() else {
            return Err(RpcError::unimplemented(
                "node/land",
                "this handle runs no nodes, so it has no repository to land in.",
                "land",
            ));
        };
        let contract = self.landable_contract(&env, &p.agent_id)?;
        let refuse = |why: String| RpcError::refused("agent_id", why, "land");
        let completion = contract.completion.as_ref().ok_or_else(|| {
            refuse("the node has not finished, so there is nothing to land".into())
        })?;
        let passed = completion.status == ExitStatus::Ok
            && completion
                .evidence
                .iter()
                .all(|e| e.exit_code == Some(0) && !e.timed_out);
        if !passed {
            return Err(refuse(format!(
                "the node did not pass its verification (it ended {:?}), so marion will not land \
                 it.",
                completion.status
            )));
        }
        let (Some(branch), Some(commit)) = (completion.branch.clone(), completion.commit.clone())
        else {
            return Err(refuse(
                "the node left no branch and commit to land (a shared-cwd node writes straight \
                 into the checkout)"
                    .into(),
            ));
        };
        if p.onto == branch {
            return Err(RpcError::refused(
                "onto",
                "a node's branch cannot be landed onto itself.",
                "land",
            ));
        }
        // Still exactly the commit the contract recorded, and a branch marion made for a task.
        crate::landing::reviewed_tip(&env.project_root, &branch, Some(&commit.0))
            .map_err(refuse)?;
        let (landed, note) = match p.mode {
            LandMode::Branch => {
                if let Some(why) = crate::landing::ref_name_refusal("onto", &p.onto) {
                    return Err(RpcError::refused("onto", why, "land"));
                }
                (
                    false,
                    marion_core::contract::landed_line(&branch, &commit.0),
                )
            }
            LandMode::Ff => {
                let done =
                    crate::landing::fast_forward_branch(&env.project_root, &p.onto, &commit.0)
                        .map_err(|why| RpcError::refused("onto", why, "land"))?;
                (true, done)
            }
        };
        Ok(NodeLandResult {
            agent_id: p.agent_id.clone(),
            branch,
            commit,
            onto: p.onto.clone(),
            mode: p.mode,
            landed,
            note,
        })
    }

    /// The contract of `agent`'s task, as `node/get` would return it: `NotFound` for a node the
    /// journal does not know or one with no contract (a root).
    fn landable_contract(
        &self,
        env: &crate::run::Env,
        agent: &AgentId,
    ) -> Result<TaskContract, RpcError> {
        self.live.refresh();
        let task = self
            .live
            .read(|r| {
                r.tree()
                    .get(agent)
                    .map(|n| n.intent.as_ref().and_then(|i| i.task_id.clone()))
            })
            .ok_or_else(|| {
                RpcError::not_found(
                    &agent.0,
                    format!("this project's journal records no node `{}`.", agent.0),
                    "land",
                )
            })?
            .ok_or_else(|| {
                RpcError::not_found(
                    &agent.0,
                    "a root has no contract and no branch of its own to land.",
                    "land",
                )
            })?;
        crate::courier::read_contract(&env.project_dir, agent, &task).map_err(|e| {
            RpcError::not_found(
                &task.0,
                format!("node `{}`'s contract could not be read: {e}", agent.0),
                "land",
            )
        })
    }
}
