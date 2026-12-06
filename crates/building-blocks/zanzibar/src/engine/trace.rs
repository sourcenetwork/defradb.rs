use std::sync::Arc;

use crate::did::Did;
use crate::thread_bounds::MaybeBoxFuture;

use super::cache::{CheckCache, NodeId, NodeTrail};
use super::{EvaluationStep, EvaluationTrace, PermissionEngine, StepResult};
use crate::error::{Error, Result};
use crate::expression::RelationExpression;
use crate::store::ZanzibarStore;
use crate::types::Subject;

impl<S> PermissionEngine<S>
where
    S: ZanzibarStore + ?Sized,
{
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_expr_with_trace<'a>(
        &'a self,
        policy_id: &'a str,
        resource: &'a str,
        object_id: &'a str,
        relation: &'a str,
        subject: &'a Did,
        expression: &'a RelationExpression,
        trail: NodeTrail,
        cache: Arc<CheckCache>,
        trace: &'a mut EvaluationTrace,
    ) -> MaybeBoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            let _evaluation = cache.budget.enter()?;
            match expression {
                RelationExpression::This => {
                    let result = self
                        .store
                        .check_permission_direct(policy_id, resource, object_id, relation, subject)
                        .await?;

                    trace.add_step(EvaluationStep {
                        expression_type: "This (direct lookup)".to_string(),
                        resource: resource.to_string(),
                        object_id: object_id.to_string(),
                        relation: relation.to_string(),
                        result: if result {
                            StepResult::Granted
                        } else {
                            StepResult::Denied
                        },
                        details: Some(format!("Direct tuple check for subject {}", subject)),
                    });

                    if result {
                        return Ok(true);
                    }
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
                                trace.add_step(EvaluationStep {
                                    expression_type: "Actor".into(),
                                    resource: resource.clone(),
                                    object_id: object_id.clone(),
                                    relation: relation.clone(),
                                    result: StepResult::Granted,
                                    details: Some(
                                        "Actor object matches the requested identity".into(),
                                    ),
                                });
                                return Ok(true);
                            }
                            continue;
                        }
                        let node_id = NodeId::new(&resource, &object_id, &relation);
                        if trail.contains(&node_id) {
                            continue;
                        }
                        let expression = self
                            .lookup
                            .get_expression(policy_id, &resource, &relation)?;
                        if self
                            .evaluate_expr_with_trace(
                                policy_id,
                                &resource,
                                &object_id,
                                &relation,
                                subject,
                                expression,
                                trail.with_node(node_id),
                                cache.clone(),
                                trace,
                            )
                            .await?
                        {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                }

                RelationExpression::ComputedUserset {
                    relation: computed_rel,
                } => {
                    let node_id = NodeId::new(resource, object_id, computed_rel);
                    if trail.contains(&node_id) {
                        trace.add_step(EvaluationStep {
                            expression_type: "ComputedUserset".to_string(),
                            resource: resource.to_string(),
                            object_id: object_id.to_string(),
                            relation: computed_rel.to_string(),
                            result: StepResult::Skipped,
                            details: Some("Cycle detected, returning false".to_string()),
                        });
                        return Ok(false);
                    }
                    let new_trail = trail.with_node(node_id);

                    trace.add_step(EvaluationStep {
                        expression_type: "ComputedUserset".to_string(),
                        resource: resource.to_string(),
                        object_id: object_id.to_string(),
                        relation: computed_rel.to_string(),
                        result: StepResult::Continuing,
                        details: Some(format!(
                            "Checking relation '{}' on same object",
                            computed_rel
                        )),
                    });

                    let computed_expr =
                        self.lookup
                            .get_expression(policy_id, resource, computed_rel)?;

                    let result = self
                        .evaluate_expr_with_trace(
                            policy_id,
                            resource,
                            object_id,
                            computed_rel,
                            subject,
                            computed_expr,
                            new_trail,
                            cache.clone(),
                            trace,
                        )
                        .await?;

                    trace.add_step(EvaluationStep {
                        expression_type: "ComputedUserset (result)".to_string(),
                        resource: resource.to_string(),
                        object_id: object_id.to_string(),
                        relation: computed_rel.to_string(),
                        result: if result {
                            StepResult::Granted
                        } else {
                            StepResult::Denied
                        },
                        details: None,
                    });

                    Ok(result)
                }

                RelationExpression::TupleToUserset {
                    tuple_relation,
                    computed_relation,
                } => {
                    trace.add_step(EvaluationStep {
                        expression_type: "TupleToUserset".to_string(),
                        resource: resource.to_string(),
                        object_id: object_id.to_string(),
                        relation: relation.to_string(),
                        result: StepResult::Continuing,
                        details: Some(format!(
                            "Following '{}' to check '{}'",
                            tuple_relation, computed_relation
                        )),
                    });

                    let targets = self
                        .store
                        .get_relation_targets(policy_id, resource, object_id, tuple_relation)
                        .await?;

                    for target in targets {
                        cache.budget.charge()?;
                        let node_id =
                            NodeId::new(&target.resource, &target.object_id, computed_relation);
                        if trail.contains(&node_id) {
                            trace.add_step(EvaluationStep {
                                expression_type: "TTU target".to_string(),
                                resource: target.resource.clone(),
                                object_id: target.object_id.clone(),
                                relation: computed_relation.to_string(),
                                result: StepResult::Skipped,
                                details: Some("Cycle detected".to_string()),
                            });
                            continue;
                        }
                        let new_trail = trail.with_node(node_id);

                        let target_expr = self.lookup.get_expression(
                            policy_id,
                            &target.resource,
                            computed_relation,
                        )?;

                        if self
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
                            .await?
                            .0
                        {
                            trace.add_step(EvaluationStep {
                                expression_type: "TTU target match".to_string(),
                                resource: target.resource.clone(),
                                object_id: target.object_id.clone(),
                                relation: computed_relation.to_string(),
                                result: StepResult::Granted,
                                details: Some(format!(
                                    "Found permission via {}:{}#{}",
                                    target.resource, target.object_id, computed_relation
                                )),
                            });
                            return Ok(true);
                        }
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
                                    continue;
                                }
                                let new_trail = trail.with_node(node_id);

                                let target_expr = self.lookup.get_expression(
                                    policy_id,
                                    &target_resource,
                                    computed_relation,
                                )?;

                                if self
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
                                    .await?
                                    .0
                                {
                                    trace.add_step(EvaluationStep {
                                        expression_type: "TTU EntitySet match".to_string(),
                                        resource: target_resource.clone(),
                                        object_id: target_object_id.clone(),
                                        relation: computed_relation.to_string(),
                                        result: StepResult::Granted,
                                        details: Some(format!(
                                            "Found permission via EntitySet {}:{}#{}",
                                            target_resource, target_object_id, computed_relation
                                        )),
                                    });
                                    return Ok(true);
                                }
                            }
                            Subject::Wildcard | Subject::TypedWildcard { .. } => {
                                trace.add_step(EvaluationStep {
                                    expression_type: "TTU Wildcard".to_string(),
                                    resource: resource.to_string(),
                                    object_id: object_id.to_string(),
                                    relation: tuple_relation.to_string(),
                                    result: StepResult::Granted,
                                    details: Some(
                                        "Wildcard on tuple relation grants access".to_string(),
                                    ),
                                });
                                return Ok(true);
                            }
                            Subject::Entity(_) => continue,
                        }
                    }

                    trace.add_step(EvaluationStep {
                        expression_type: "TupleToUserset (result)".to_string(),
                        resource: resource.to_string(),
                        object_id: object_id.to_string(),
                        relation: relation.to_string(),
                        result: StepResult::Denied,
                        details: Some("No matching TTU path found".to_string()),
                    });

                    Ok(false)
                }

                RelationExpression::FixedTargetUserset {
                    target_resource,
                    target_object_id,
                    computed_relation,
                } => {
                    trace.add_step(EvaluationStep {
                        expression_type: "FixedTargetUserset".to_string(),
                        resource: resource.to_string(),
                        object_id: object_id.to_string(),
                        relation: relation.to_string(),
                        result: StepResult::Continuing,
                        details: Some(format!(
                            "Checking '{computed_relation}' on {target_resource}:{target_object_id}"
                        )),
                    });

                    // One budget charge, as `evaluate_expr_inner` charges for
                    // the same arm, so an explanation consumes the same steps
                    // a check does (a cycle included).
                    cache.budget.charge()?;
                    let node_id = NodeId::new(target_resource, target_object_id, computed_relation);
                    if trail.contains(&node_id) {
                        trace.add_step(EvaluationStep {
                            expression_type: "FixedTargetUserset target".to_string(),
                            resource: target_resource.to_string(),
                            object_id: target_object_id.to_string(),
                            relation: computed_relation.to_string(),
                            result: StepResult::Skipped,
                            details: Some("Cycle detected".to_string()),
                        });
                        trace.add_step(EvaluationStep {
                            expression_type: "FixedTargetUserset (result)".to_string(),
                            resource: resource.to_string(),
                            object_id: object_id.to_string(),
                            relation: relation.to_string(),
                            result: StepResult::Denied,
                            details: Some("The fixed target cycles back".to_string()),
                        });
                        return Ok(false);
                    }
                    let new_trail = trail.with_node(node_id);

                    let target_expr = self.lookup.get_expression(
                        policy_id,
                        target_resource,
                        computed_relation,
                    )?;

                    let granted = self
                        .evaluate_expr_cached(
                            policy_id,
                            target_resource,
                            target_object_id,
                            computed_relation,
                            subject,
                            target_expr,
                            new_trail,
                            cache.clone(),
                        )
                        .await?
                        .0;

                    trace.add_step(EvaluationStep {
                        expression_type: "FixedTargetUserset (result)".to_string(),
                        resource: resource.to_string(),
                        object_id: object_id.to_string(),
                        relation: relation.to_string(),
                        result: if granted {
                            StepResult::Granted
                        } else {
                            StepResult::Denied
                        },
                        details: Some(if granted {
                            format!(
                                "Found permission via {target_resource}:{target_object_id}#{computed_relation}"
                            )
                        } else {
                            "The fixed target grants nothing".to_string()
                        }),
                    });

                    Ok(granted)
                }

                RelationExpression::Union(exprs) => {
                    trace.add_step(EvaluationStep {
                        expression_type: "Union".to_string(),
                        resource: resource.to_string(),
                        object_id: object_id.to_string(),
                        relation: relation.to_string(),
                        result: StepResult::Continuing,
                        details: Some(format!("Evaluating {} branches (OR)", exprs.len())),
                    });

                    for (i, expr) in exprs.iter().enumerate() {
                        if self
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
                            .await?
                            .0
                        {
                            trace.add_step(EvaluationStep {
                                expression_type: format!("Union branch {}", i + 1),
                                resource: resource.to_string(),
                                object_id: object_id.to_string(),
                                relation: relation.to_string(),
                                result: StepResult::Granted,
                                details: Some("Branch succeeded, short-circuiting".to_string()),
                            });
                            return Ok(true);
                        }
                    }

                    trace.add_step(EvaluationStep {
                        expression_type: "Union (result)".to_string(),
                        resource: resource.to_string(),
                        object_id: object_id.to_string(),
                        relation: relation.to_string(),
                        result: StepResult::Denied,
                        details: Some("All branches failed".to_string()),
                    });

                    Ok(false)
                }

                RelationExpression::Intersection(exprs) => {
                    trace.add_step(EvaluationStep {
                        expression_type: "Intersection".to_string(),
                        resource: resource.to_string(),
                        object_id: object_id.to_string(),
                        relation: relation.to_string(),
                        result: StepResult::Continuing,
                        details: Some(format!("Evaluating {} branches (AND)", exprs.len())),
                    });

                    for (i, expr) in exprs.iter().enumerate() {
                        if !self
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
                            .await?
                            .0
                        {
                            trace.add_step(EvaluationStep {
                                expression_type: format!("Intersection branch {}", i + 1),
                                resource: resource.to_string(),
                                object_id: object_id.to_string(),
                                relation: relation.to_string(),
                                result: StepResult::Denied,
                                details: Some("Branch failed, short-circuiting".to_string()),
                            });
                            return Ok(false);
                        }
                    }

                    trace.add_step(EvaluationStep {
                        expression_type: "Intersection (result)".to_string(),
                        resource: resource.to_string(),
                        object_id: object_id.to_string(),
                        relation: relation.to_string(),
                        result: StepResult::Granted,
                        details: Some("All branches succeeded".to_string()),
                    });

                    Ok(true)
                }

                RelationExpression::Difference { base, subtract } => {
                    trace.add_step(EvaluationStep {
                        expression_type: "Difference".to_string(),
                        resource: resource.to_string(),
                        object_id: object_id.to_string(),
                        relation: relation.to_string(),
                        result: StepResult::Continuing,
                        details: Some("Evaluating base AND NOT subtract".to_string()),
                    });

                    let (base_result, _) = self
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

                    if !base_result {
                        trace.add_step(EvaluationStep {
                            expression_type: "Difference (base)".to_string(),
                            resource: resource.to_string(),
                            object_id: object_id.to_string(),
                            relation: relation.to_string(),
                            result: StepResult::Denied,
                            details: Some("Base expression failed".to_string()),
                        });
                        return Ok(false);
                    }

                    let (subtract_result, subtract_tainted) = self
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

                    if subtract_tainted {
                        return Err(Error::IndeterminateExclusion);
                    }
                    let final_result = !subtract_result;
                    trace.add_step(EvaluationStep {
                        expression_type: "Difference (result)".to_string(),
                        resource: resource.to_string(),
                        object_id: object_id.to_string(),
                        relation: relation.to_string(),
                        result: if final_result {
                            StepResult::Granted
                        } else {
                            StepResult::Denied
                        },
                        details: Some(format!(
                            "Base=true, Subtract={}, Result={}",
                            subtract_result, final_result
                        )),
                    });

                    Ok(final_result)
                }
            }
        })
    }
}
