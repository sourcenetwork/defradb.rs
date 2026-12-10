use std::sync::Arc;

use crate::did::Did;
use crate::thread_bounds::MaybeBoxFuture;

use super::cache::{CheckCache, CheckKey, NodeId, NodeTrail};
use super::PermissionEngine;
use crate::error::{Error, Result};
use crate::expression::RelationExpression;
use crate::store::ZanzibarStore;
use crate::types::Subject;

/// Evaluation result paired with a `tainted` flag.
///
/// A result is *tainted* when it depended on a cycle truncation (a node revisited
/// on the current trail, evaluated as `false`). Such a result is only valid for
/// the trail that produced it (the same node reached via a different trail can
/// resolve differently), so a tainted result must NOT be memoized in the
/// trail-independent [`CheckCache`].
type Eval = (bool, bool);

impl<S> PermissionEngine<S>
where
    S: ZanzibarStore + ?Sized,
{
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_expr_cached<'a>(
        &'a self,
        policy_id: &'a str,
        resource: &'a str,
        object_id: &'a str,
        relation: &'a str,
        subject: &'a Did,
        expression: &'a RelationExpression,
        trail: NodeTrail,
        cache: Arc<CheckCache>,
    ) -> MaybeBoxFuture<'a, Result<Eval>> {
        Box::pin(async move {
            let key = CheckKey::new(policy_id, resource, object_id, relation, subject);
            if let Some(cached) = cache.get(&key) {
                cache.budget.charge()?;
                // Only untainted results are ever stored, so a hit is trail-independent.
                return Ok((cached, false));
            }

            let (value, tainted) = self
                .evaluate_expr_inner(
                    policy_id,
                    resource,
                    object_id,
                    relation,
                    subject,
                    expression,
                    trail,
                    cache.clone(),
                )
                .await?;

            if !tainted {
                cache.set(key, value);
            }

            Ok((value, tainted))
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_expr_inner<'a>(
        &'a self,
        policy_id: &'a str,
        resource: &'a str,
        object_id: &'a str,
        relation: &'a str,
        subject: &'a Did,
        expression: &'a RelationExpression,
        trail: NodeTrail,
        cache: Arc<CheckCache>,
    ) -> MaybeBoxFuture<'a, Result<Eval>> {
        Box::pin(async move {
            let _evaluation = cache.budget.enter()?;
            match expression {
                RelationExpression::This => {
                    let granted = self
                        .store
                        .check_permission_direct(policy_id, resource, object_id, relation, subject)
                        .await?;
                    if granted {
                        return Ok((true, false));
                    }
                    let mut tainted = false;
                    for target in self
                        .store
                        .get_relation_subjects(policy_id, resource, object_id, relation)
                        .await?
                    {
                        cache.budget.charge()?;
                        let Subject::EntitySet {
                            resource,
                            object_id,
                            relation,
                        } = target
                        else {
                            continue;
                        };
                        if relation.is_empty() {
                            if self.lookup.is_actor_resource(policy_id, &resource)
                                && object_id == subject.as_str()
                            {
                                return Ok((true, false));
                            }
                            continue;
                        }
                        let node_id = NodeId::new(&resource, &object_id, &relation);
                        if trail.contains(&node_id) {
                            tainted = true;
                            continue;
                        }
                        let expression = self
                            .lookup
                            .get_expression(policy_id, &resource, &relation)?;
                        let (granted, target_tainted) = self
                            .evaluate_expr_cached(
                                policy_id,
                                &resource,
                                &object_id,
                                &relation,
                                subject,
                                expression,
                                trail.with_node(node_id),
                                cache.clone(),
                            )
                            .await?;
                        if granted {
                            return Ok((true, target_tainted));
                        }
                        tainted |= target_tainted;
                    }
                    Ok((false, tainted))
                }

                RelationExpression::ComputedUserset {
                    relation: computed_rel,
                } => {
                    let node_id = NodeId::new(resource, object_id, computed_rel);
                    if trail.contains(&node_id) {
                        // Cycle truncation: trail-dependent, must not be cached.
                        return Ok((false, true));
                    }
                    let new_trail = trail.with_node(node_id);

                    let computed_expr =
                        self.lookup
                            .get_expression(policy_id, resource, computed_rel)?;

                    self.evaluate_expr_cached(
                        policy_id,
                        resource,
                        object_id,
                        computed_rel,
                        subject,
                        computed_expr,
                        new_trail,
                        cache.clone(),
                    )
                    .await
                }

                RelationExpression::TupleToUserset {
                    tuple_relation,
                    computed_relation,
                } => {
                    let mut tainted = false;

                    let targets = self
                        .store
                        .get_relation_targets(policy_id, resource, object_id, tuple_relation)
                        .await?;

                    for target in targets {
                        cache.budget.charge()?;
                        let node_id =
                            NodeId::new(&target.resource, &target.object_id, computed_relation);
                        if trail.contains(&node_id) {
                            // Skipping a cycled target taints the eventual `false`.
                            tainted = true;
                            continue;
                        }
                        let new_trail = trail.with_node(node_id);

                        let target_expr = self.lookup.get_expression(
                            policy_id,
                            &target.resource,
                            computed_relation,
                        )?;

                        let (granted, t) = self
                            .evaluate_expr_cached(
                                policy_id,
                                &target.resource,
                                &target.object_id,
                                computed_relation,
                                subject,
                                target_expr,
                                new_trail,
                                cache.clone(),
                            )
                            .await?;
                        if granted {
                            return Ok((true, t));
                        }
                        tainted |= t;
                    }

                    let subjects = self
                        .store
                        .get_relation_subjects(policy_id, resource, object_id, tuple_relation)
                        .await?;

                    for subj in subjects {
                        cache.budget.charge()?;
                        match subj {
                            Subject::EntitySet {
                                resource: target_resource,
                                object_id: target_object_id,
                                relation: _,
                            } => {
                                let node_id = NodeId::new(
                                    &target_resource,
                                    &target_object_id,
                                    computed_relation,
                                );
                                if trail.contains(&node_id) {
                                    tainted = true;
                                    continue;
                                }
                                let new_trail = trail.with_node(node_id);

                                let target_expr = self.lookup.get_expression(
                                    policy_id,
                                    &target_resource,
                                    computed_relation,
                                )?;

                                let (granted, t) = self
                                    .evaluate_expr_cached(
                                        policy_id,
                                        &target_resource,
                                        &target_object_id,
                                        computed_relation,
                                        subject,
                                        target_expr,
                                        new_trail,
                                        cache.clone(),
                                    )
                                    .await?;
                                if granted {
                                    return Ok((true, t));
                                }
                                tainted |= t;
                            }
                            Subject::Wildcard | Subject::TypedWildcard { .. } => {
                                return Ok((true, false));
                            }
                            Subject::Entity(_) => {
                                continue;
                            }
                        }
                    }

                    Ok((false, tainted))
                }

                RelationExpression::FixedTargetUserset {
                    target_resource,
                    target_object_id,
                    computed_relation,
                } => {
                    // A fixed-target arrow names its one target here instead of
                    // reading it from stored tuples. It is evaluated exactly as
                    // `TupleToUserset` evaluates each of its targets: same cache
                    // key, one budget charge, the same trail node and taint.
                    cache.budget.charge()?;
                    let node_id = NodeId::new(target_resource, target_object_id, computed_relation);
                    if trail.contains(&node_id) {
                        // The one target cycles back onto the trail: truncated,
                        // so trail-dependent, exactly as a cycled TTU target.
                        return Ok((false, true));
                    }
                    let new_trail = trail.with_node(node_id);
                    let target_expr = self.lookup.get_expression(
                        policy_id,
                        target_resource,
                        computed_relation,
                    )?;
                    self.evaluate_expr_cached(
                        policy_id,
                        target_resource,
                        target_object_id,
                        computed_relation,
                        subject,
                        target_expr,
                        new_trail,
                        cache.clone(),
                    )
                    .await
                }

                RelationExpression::Union(exprs) => {
                    let mut tainted = false;
                    for expr in exprs {
                        let (granted, t) = self
                            .evaluate_expr_inner(
                                policy_id,
                                resource,
                                object_id,
                                relation,
                                subject,
                                expr,
                                trail.clone(),
                                cache.clone(),
                            )
                            .await?;
                        if granted {
                            // A true short-circuits on this branch alone.
                            return Ok((true, t));
                        }
                        tainted |= t;
                    }
                    Ok((false, tainted))
                }

                RelationExpression::Intersection(exprs) => {
                    let mut tainted = false;
                    for expr in exprs {
                        let (granted, t) = self
                            .evaluate_expr_inner(
                                policy_id,
                                resource,
                                object_id,
                                relation,
                                subject,
                                expr,
                                trail.clone(),
                                cache.clone(),
                            )
                            .await?;
                        if !granted {
                            // A false short-circuits on this branch alone.
                            return Ok((false, t));
                        }
                        tainted |= t;
                    }
                    Ok((true, tainted))
                }

                RelationExpression::Difference { base, subtract } => {
                    let (base_granted, base_tainted) = self
                        .evaluate_expr_inner(
                            policy_id,
                            resource,
                            object_id,
                            relation,
                            subject,
                            base,
                            trail.clone(),
                            cache.clone(),
                        )
                        .await?;

                    if !base_granted {
                        return Ok((false, base_tainted));
                    }

                    let (subtract_granted, subtract_tainted) = self
                        .evaluate_expr_inner(
                            policy_id,
                            resource,
                            object_id,
                            relation,
                            subject,
                            subtract,
                            trail,
                            cache.clone(),
                        )
                        .await?;

                    // A truncated cycle is not proof of absence. Negating it
                    // could grant the very permission being excluded.
                    if subtract_tainted {
                        return Err(Error::IndeterminateExclusion);
                    }
                    Ok((!subtract_granted, base_tainted))
                }
            }
        })
    }
}
