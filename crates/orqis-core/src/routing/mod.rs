pub mod chat_router;
pub mod cost_model;
pub mod registry;
pub mod residency;
pub mod static_router;
pub mod stats;

pub use chat_router::{classify, route_chat};
pub use cost_model::{
    capability_of, simulate, CostModel, CostRouter, Decision, GreedyRouter, ModelCost, PlanChoice,
    RoutePlan, StepDemand, EPS, PREFER_OWN_S, UNLOAD_S,
};
pub use registry::{
    build as build_router, cost_routers, describe as describe_routers, get as get_router,
    names as router_names, register_router, resolve as resolve_router, RouterRegistration,
    DEFAULT as DEFAULT_ROUTER, STATIC as STATIC_ROUTER,
};
pub use residency::{
    available_policies, describe_policies, make_policy, policy_names, register_policy, LruPolicy,
    PolicyRegistration, ResidencyPolicy, ResidencyState, StaticPolicy, BUILTIN_POLICIES,
    DEFAULT_POLICY,
};
pub use static_router::{route_static, FALLBACK_ORDER};
pub use stats::{RoutingStats, ALPHA, DEFAULT_COMPLETION_TOKENS, DEFAULT_PROMPT_TOKENS};
