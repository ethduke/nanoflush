use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

use nanoflush::{
    HintTier, NanoUsd, SwarmMode,
    cost::{StepDigest, TurnTelemetry, default_context_window_tokens},
    dispatch,
    eval::{LoggedEvalEvent, parse_score},
    min_context_tokens_before_referee,
    plan::{Direction, Plan, TargetChoice},
    referee::build_two_gate_referee_prompt,
    select_hint_tier,
    workspace::{remove_tree_force, stage_isolated_agent_home, validate_keep_path},
};
use serde_json::Value;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn make_temp_dir(label: &str) -> PathBuf {
    let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "nanoflush-test-{label}-{}-{seq}",
        std::process::id()
    ));
    drop(remove_tree_force(&dir));
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

#[test]
fn target_policy_multi_tier_hints_and_mechanical_stall_headroom() {
    let plan = Plan {
        goal: "Minimize VLIW kernel cycles".to_owned(),
        keep: vec!["perf_takehome.py".to_owned()],
        eval_command: "python3 eval.py".to_owned(),
        direction: Direction::Minimize,
        unit: "cycles".to_owned(),
        baseline_score: 147_734.0,
        hint_first_leg: false,
        targets: Vec::new(),
        rationale: "Multi-tier LLM stretch target mode".to_owned(),
        leg_budget_usd: NanoUsd::parse_decimal("45").expect("parse $45"),
        total_budget_usd: None,
        eval_timeout_secs: 60,
    };
    plan.validate().expect("valid plan");

    assert_eq!(plan.select_target(0, 147_734.0), TargetChoice::Unhinted);
    assert_eq!(plan.select_target(1, 953.0), TargetChoice::DynamicStretch);

    // Parallel greedy swarm slots at 0 stalls span Medium, Bold, and Tight simultaneously:
    assert_eq!(select_hint_tier(0, 1, 0, true), HintTier::Medium);
    assert_eq!(select_hint_tier(1, 1, 0, true), HintTier::Bold);
    assert_eq!(select_hint_tier(2, 1, 0, true), HintTier::Tight);
    // After >=2 stalled waves, tiers tighten automatically near unknown floors:
    assert_eq!(select_hint_tier(1, 3, 2, true), HintTier::Tight);

    // Single-agent and isolated lineages never gamble solo generations on Bold:
    assert_eq!(select_hint_tier(0, 1, 0, false), HintTier::Medium);
    assert_eq!(select_hint_tier(1, 1, 0, false), HintTier::Medium);
    assert_eq!(select_hint_tier(0, 2, 0, false), HintTier::Medium);
    assert_eq!(select_hint_tier(0, 2, 1, false), HintTier::Tight);

    // Mechanical context-token headroom on stalls (`0 -> 100K -> 200K -> 300K -> 400K` on 1M window):
    assert_eq!(min_context_tokens_before_referee(1_000_000, 0), 0);
    assert_eq!(min_context_tokens_before_referee(1_000_000, 1), 100_000);
    assert_eq!(min_context_tokens_before_referee(1_000_000, 2), 200_000);
    assert_eq!(min_context_tokens_before_referee(1_000_000, 9), 400_000);

    assert_eq!(
        default_context_window_tokens(Some("claude-opus-5-5")),
        1_000_000
    );
    assert_eq!(
        default_context_window_tokens(Some("gpt-6.2-astra")),
        500_000
    );
    assert_eq!(SwarmMode::default(), SwarmMode::Greedy);
    assert_eq!(SwarmMode::parse("greedy").unwrap(), SwarmMode::Greedy);
    assert_eq!(SwarmMode::parse("isolated").unwrap(), SwarmMode::Isolated);
    assert!(SwarmMode::parse("islands").is_err());
}

#[test]
fn path_validation_and_score_parsing() {
    assert!(validate_keep_path("src/strategy.rs").is_ok());
    assert!(validate_keep_path("../outside.py").is_err());
    assert!(validate_keep_path("/etc/passwd").is_err());
    assert!(validate_keep_path(".git/config").is_err());
    assert!(validate_keep_path(".claude/memory.md").is_err());
    assert!(validate_keep_path(".nanoflush/plan.json").is_err());
    assert!(validate_keep_path(".nc-climb/plan.json").is_err());
    assert!(validate_keep_path(".nc-research/plan.json").is_err());

    assert_eq!(
        parse_score("running tests...\nNANOCLIMB_SCORE=910\n"),
        Some(910.0)
    );
    assert_eq!(
        parse_score("running tests...\nSCORE: 912 cycles\n"),
        Some(912.0)
    );
    assert_eq!(
        parse_score("{\"valid\":true,\"score\":706.15}\n"),
        Some(706.15)
    );
    assert_eq!(parse_score("log line\n890\n"), Some(890.0));
    assert_eq!(parse_score("no score here\n"), None);
}

#[test]
fn live_cost_context_tokens_and_content_blocks_extraction() {
    let mut telemetry = TurnTelemetry::new();
    telemetry.observe_json_line(
        r#"{"protocol_version":1,"request_id":"r1","seq":1,"type":"input.accepted","payload":{"session_id":"sess-abc","turn_id":"t1","item_id":"i1","kind":"prompt"}}"#,
    );
    telemetry.observe_json_line(
        r#"{"protocol_version":1,"request_id":"r1","seq":2,"type":"model.call.completed","payload":{"call_index":1,"model":"claude-opus-5-5","usage":{"input_tokens":350000,"input_tokens_details":{"cached_tokens":200000,"cache_write_tokens":50000},"output_tokens":15500}}}"#,
    );
    assert_eq!(telemetry.session_id(), Some("sess-abc"));
    assert_eq!(telemetry.live_context_tokens(), 350_000);
    assert_eq!(telemetry.cost(), NanoUsd::parse_decimal("1.0").expect("$1"));

    telemetry.observe_json_line(
        r#"{"protocol_version":1,"request_id":"r1","seq":3,"type":"run.completed","payload":{"status":"completed","cost_usd":1.05,"cost_status":"reported_by_provider"}}"#,
    );
    assert_eq!(
        telemetry.cost(),
        NanoUsd::parse_decimal("1.05").expect("$1.05")
    );
    assert_eq!(telemetry.terminal_status(), Some("completed"));

    // Verify Code-Mode `exec` wrapper deduplication + `Thought` inheritance + wall-clock timing + `content_blocks`:
    let mut cm = TurnTelemetry::new();
    cm.observe_json_line(
        r#"{"protocol_version":1,"request_id":"r2","seq":0,"type":"assistant.delta","payload":{"text":"Testing fused schedule pass before integrating."}}"#,
    );
    cm.observe_json_line(
        r#"{"protocol_version":1,"request_id":"r2","seq":1,"type":"model.call.completed","payload":{"call_index":1,"duration_ns":3000000000,"model":"claude-opus-5-5","usage":{"input_tokens":1000,"output_tokens":100}}}"#,
    );
    cm.observe_json_line(
        r#"{"protocol_version":1,"request_id":"r2","seq":2,"type":"tool.call","payload":{"call_id":"toolu_abc","tool":"exec","arguments":{"code":"await tools.Bash({command:'python3 sim.py'})"}}}"#,
    );
    cm.observe_json_line(
        r#"{"protocol_version":1,"request_id":"r2","seq":3,"type":"tool.call","payload":{"call_id":"toolu_abc/code-1","tool":"Bash","arguments":{"command":"python3 sim.py"}}}"#,
    );
    cm.observe_json_line(
        r#"{"protocol_version":1,"request_id":"r2","seq":4,"type":"tool.result","payload":{"call_id":"toolu_abc/code-1","parent_call_id":"toolu_abc","started_after_ns":100000000,"duration_ns":12500000000,"tool":"Bash","result":"SCORE: 904"}}"#,
    );
    cm.observe_json_line(
        r#"{"protocol_version":1,"request_id":"r2","seq":5,"type":"tool.result","payload":{"call_id":"toolu_abc","duration_ns":12700000000,"tool":"exec","result":{"content_blocks":[{"type":"text","text":"Script completed\nWall time 12.7s\nOutput:\n"}]}}}"#,
    );
    assert_eq!(cm.tool_calls(), 1);
    assert_eq!(cm.steps().len(), 1);
    assert_eq!(cm.steps()[0].tool, "Bash");
    assert_eq!(
        cm.steps()[0].note,
        "Testing fused schedule pass before integrating."
    );
    assert_eq!(cm.steps()[0].command_summary, "python3 sim.py");
    assert_eq!(cm.steps()[0].output_summary, "SCORE: 904");
    assert_eq!(cm.steps()[0].duration_secs, Some(12.5));
    // Parent `exec` (12.7s) + model call (3.0s) = 15.7s total without double-counting child 12.5s!
    assert!((cm.telemetry_elapsed_secs() - 15.7).abs() < 0.05);

    cm.observe_json_line(
        r#"{"protocol_version":1,"request_id":"r2","seq":6,"type":"tool.call","payload":{"call_id":"toolu_wait","tool":"wait","arguments":{"cell_id":"12","yield_time_ms":60000}}}"#,
    );
    cm.observe_json_line(
        r#"{"protocol_version":1,"request_id":"r2","seq":7,"type":"tool.result","payload":{"call_id":"toolu_wait","duration_ns":590000000000,"tool":"wait","result":{"content_blocks":[{"type":"text","text":"Script completed\nWall time 0.0s"},{"type":"text","text":"sweep seed=44 -> 887 cycles"}]}}}"#,
    );
    assert_eq!(cm.tool_calls(), 2);
    assert_eq!(cm.steps()[1].tool, "wait");
    assert_eq!(cm.steps()[1].output_summary, "sweep seed=44 -> 887 cycles");
    assert_eq!(cm.steps()[1].duration_secs, Some(590.0));

    // Verify referee prompt renders Thought notes, evaluation @Xm timestamps, step durations, and in-flight running time:
    let plan = Plan {
        goal: "Minimize VLIW cycles".to_owned(),
        keep: vec!["perf_takehome.py".to_owned()],
        eval_command: "python3 eval.py".to_owned(),
        direction: Direction::Minimize,
        unit: "cycles".to_owned(),
        baseline_score: 147_734.0,
        hint_first_leg: false,
        targets: Vec::new(),
        rationale: "test".to_owned(),
        leg_budget_usd: NanoUsd::parse_decimal("45").unwrap(),
        total_budget_usd: None,
        eval_timeout_secs: 60,
    };
    let mut steps_vec = cm.steps().to_vec();
    steps_vec.push(StepDigest {
        call_id: "inflight".to_owned(),
        note: "Polling long SA run".to_owned(),
        tool: "Bash".to_owned(),
        command_summary: "sleep 900".to_owned(),
        output_summary: String::new(),
        is_code_write: false,
        at_secs: 3_600.0,
        duration_secs: None,
    });
    let evals = vec![LoggedEvalEvent {
        score: 882.0,
        improved: true,
        elapsed_secs: Some(2_550.0),
    }];
    let ref_prompt = build_two_gate_referee_prompt(&plan, 887.0, &evals, &steps_vec, 4_320.0);
    assert!(ref_prompt.contains("(elapsed wall-clock: 72.0m)"));
    assert!(ref_prompt.contains("eval#1@42.5m:882 [NEW BEST]"));
    assert!(ref_prompt.contains("initial parameter fit for a newly added feature"));
    assert!(ref_prompt.contains("Thought: Testing fused schedule pass before integrating."));
    assert!(ref_prompt.contains("12.5s]"));
    assert!(ref_prompt.contains("9.8m]"));
    assert!(ref_prompt.contains("[Step 3 | @60.0m, running 12.0m]"));

    // Verify `[NEW BEST]` milestones are never dropped when >16 diagnostic evaluations follow!
    let mut many_evals = vec![
        LoggedEvalEvent {
            score: 885.0,
            improved: true,
            elapsed_secs: Some(600.0),
        },
        LoggedEvalEvent {
            score: 884.0,
            improved: false,
            elapsed_secs: Some(900.0),
        },
        LoggedEvalEvent {
            score: 882.0,
            improved: true,
            elapsed_secs: Some(1_800.0),
        },
    ];
    for i in 0..20 {
        many_evals.push(LoggedEvalEvent {
            score: 883.0 + f64::from(i % 3),
            improved: false,
            elapsed_secs: Some(1_920.0 + f64::from(i) * 60.0),
        });
    }
    let long_prompt = build_two_gate_referee_prompt(&plan, 887.0, &many_evals, &steps_vec, 4_320.0);
    assert!(
        long_prompt.contains("eval#1@10.0m:885 [NEW BEST]"),
        "dropped eval#1 [NEW BEST]: {long_prompt}"
    );
    assert!(
        long_prompt.contains("eval#2@15.0m:884 [NEW BEST]"),
        "dropped eval#2 [NEW BEST]: {long_prompt}"
    );
    assert!(
        long_prompt.contains("eval#3@30.0m:882 [NEW BEST]"),
        "dropped eval#3 [NEW BEST]: {long_prompt}"
    );
    assert!(
        long_prompt.contains("..., eval#16@"),
        "missing gap marker before recent 8 evals: {long_prompt}"
    );
    assert!(
        long_prompt.contains("eval#23@51.0m:"),
        "missing latest evaluation: {long_prompt}"
    );

    // Also test >8 earlier `[NEW BEST]` milestones (e.g. 12 incremental steps + 10 diagnostic evals):
    // both the first and the most recent earlier `[NEW BEST]` must be preserved!
    let mut staircase_evals = Vec::new();
    for i in 0..12 {
        staircase_evals.push(LoggedEvalEvent {
            score: 880.0 - f64::from(i),
            improved: true,
            elapsed_secs: Some(300.0 + f64::from(i) * 120.0),
        });
    }
    for i in 0..10 {
        staircase_evals.push(LoggedEvalEvent {
            score: 875.0 + f64::from(i % 2),
            improved: false,
            elapsed_secs: Some(1_800.0 + f64::from(i) * 60.0),
        });
    }
    let staircase_prompt =
        build_two_gate_referee_prompt(&plan, 887.0, &staircase_evals, &steps_vec, 4_320.0);
    assert!(staircase_prompt.contains("eval#1@5.0m:880 [NEW BEST]"));
    assert!(staircase_prompt.contains("eval#12@27.0m:869 [NEW BEST]"));
    assert!(staircase_prompt.contains("eval#22@39.0m:"));
}

#[test]
fn isolated_home_strips_oauth_refresh_token_and_creates_readonly_copy() {
    let root = make_temp_dir("oauth-strip");
    let fake_host_claude = root.join("host_claude");
    fs::create_dir_all(&fake_host_claude).unwrap();
    let creds_path = fake_host_claude.join(".credentials.json");
    fs::write(
        &creds_path,
        r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-valid-token","refreshToken":"sk-ant-ort01-single-use-secret","expiresAt":9999999999999,"scopes":["user:inference"]}}"#,
    )
    .unwrap();

    let home_src_check = root.join("staged_check");
    let _ = stage_isolated_agent_home(&home_src_check).unwrap();

    let repo = stage_sample_repo(&root);
    let mock_nc = root.join("check_creds_nc.py");
    fs::write(
        &mock_nc,
        r#"#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys
args = sys.argv[1:]
assert "--ephemeral" not in args and "--no-codesign" in args, f"unexpected worker args: {args}"
work_dir = args[args.index("-C") + 1]
os.chdir(work_dir)
_ = sys.stdin.read()
cl_dir = pathlib.Path(os.environ["CLAUDE_CONFIG_DIR"])
cred_file = cl_dir / ".credentials.json"
assert cred_file.is_file(), "missing staged .credentials.json"
assert not cred_file.is_symlink(), ".credentials.json must NOT be a symlink!"
assert not os.access(cred_file, os.W_OK), ".credentials.json must be read-only (0444)!"
data = json.loads(cred_file.read_text())
assert data["claudeAiOauth"]["accessToken"] == "sk-ant-oat01-valid-token"
assert "refreshToken" not in data["claudeAiOauth"], "refreshToken leaked into worker home!"
tmp_dir = pathlib.Path(os.environ["TMPDIR"])
assert tmp_dir.is_dir() and "agent_home" in str(tmp_dir), f"TMPDIR not isolated: {tmp_dir}"

assert os.environ.get("NANOCLIMB_WORKER_SLOT") == "0", f"missing NANOCLIMB_WORKER_SLOT: {os.environ.get('NANOCLIMB_WORKER_SLOT')}"
assert os.environ.get("NC_WORKER_SLOT") == "0", f"missing NC_WORKER_SLOT: {os.environ.get('NC_WORKER_SLOT')}"
marker = pathlib.Path(sys.argv[0]).parent / "transient_once.flag"
if not marker.exists():
    marker.write_text("1")
    sys.stderr.write("transient upstream 502\n")
    sys.exit(1)
open("solver.py", "w").write("def answer():\n    return 42\n\ndef cycles():\n    return 150\n")
subprocess.run(["nanoclimb-eval"], check=True)
subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"], start_new_session=True)
print(json.dumps({"protocol_version":1,"request_id":"r1","seq":1,"type":"input.accepted","payload":{"session_id":"s-bad"}}), flush=True)
print(json.dumps({"protocol_version":1,"request_id":"r1","seq":2,"type":"tool.call","payload":{"call_id":"c1","tool":"Bash","arguments":{"command":"nanoclimb-eval"}}}), flush=True)
print(json.dumps({"protocol_version":1,"request_id":"r1","seq":3,"type":"run.failed","payload":{"status":"failed","cost_usd":1.25}}), flush=True)
sys.exit(1)
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&mock_nc, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let started = std::time::Instant::now();
    let bin = env!("CARGO_BIN_EXE_nanoflush");
    let run_out = Command::new(bin)
        .env("CLAUDE_CONFIG_DIR", &fake_host_claude)
        .args([
            "--cd",
            repo.to_str().unwrap(),
            "--nc",
            mock_nc.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--unit",
            "cycles",
            "--legs",
            "1",
            "--no-referee",
            "--yes",
            "Minimize cycles",
        ])
        .output()
        .expect("run robustness e2e test");
    let elapsed = started.elapsed();
    assert!(
        run_out.status.success(),
        "robustness e2e failed:\nstderr:\n{}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert!(
        elapsed.as_secs() < 10,
        "pump_events hung on orphaned child holding pipe open! elapsed={elapsed:?}"
    );
    let st = read_status_json(&repo);
    assert_eq!(st["incumbent_score"].as_f64(), Some(150.0));
    let legs = st["completed_legs"].as_array().unwrap();
    assert_eq!(legs.len(), 1);
    assert_eq!(legs[0]["turns"].as_u64(), Some(1));
    assert_eq!(legs[0]["stop_reason"].as_str(), Some("turn_error_reset"));

    drop(remove_tree_force(&root));
}

#[test]
fn end_to_end_nanoclimb_eval_path_checkpoint_sandbox_lockdown_and_token_stall_headroom() {
    let root = make_temp_dir("e2e-referee");
    let repo = stage_sample_repo(&root);
    let mock_nc = root.join("mock_nanocode.py");
    write_mock_nanocode(&mock_nc);

    let bin = env!("CARGO_BIN_EXE_nanoflush");
    // Deterministic init + 3 legs:
    // - Leg 1 (unhinted): evaluates `/tmp/out_of_tree_200.py` via `nanoclimb-eval <path>` without writing
    //   `work/solver.py`, gets killed by +5% referee (score=84 >= 82), and `200.0` is preserved!
    // - Leg 2 (stalls=0, tier=medium -> target=120, min_ctx=0): killed by referee at 60K -> stalls=1!
    // - Leg 3 (stalls=1, tier=tight -> target=180, min_ctx=100K): referee holds off at 60K < 100K -> lands 80!
    let run_out = Command::new(bin)
        .args([
            "--cd",
            repo.to_str().expect("utf8 path"),
            "--nc",
            mock_nc.to_str().expect("utf8 mock path"),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--unit",
            "cycles",
            "--leg-usd",
            "45",
            "--legs",
            "3",
            "--yes",
            "Minimize cycles in solver.py",
        ])
        .output()
        .expect("run nanoflush binary");
    assert!(
        run_out.status.success(),
        "nanoflush failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );

    let status = read_status_json(&repo);
    assert_eq!(status["baseline_score"].as_f64(), Some(1_000.0));
    assert_eq!(status["incumbent_score"].as_f64(), Some(80.0));
    let legs = status["completed_legs"].as_array().expect("completed_legs");
    assert_eq!(legs.len(), 3);

    // Leg 1: unhinted, out-of-tree `nanoclimb-eval /tmp/out_of_tree_200.py` auto-checkpointed 200!
    assert!(legs[0]["target_hint"].is_null());
    assert_eq!(legs[0]["plateau_threshold"].as_u64(), Some(80));
    assert_eq!(legs[0]["stop_reason"].as_str(), Some("plateau_reset"));
    assert_eq!(legs[0]["leg_best_score"].as_f64(), Some(200.0));

    // Leg 2: medium tier stretch target = 120, halted early at 60K -> stall!
    assert_eq!(legs[1]["hint_tier"].as_str(), Some("medium"));
    assert_eq!(legs[1]["target_hint"].as_f64(), Some(120.0));
    assert_eq!(legs[1]["plateau_threshold"].as_u64(), Some(80));
    assert_eq!(legs[1]["stop_reason"].as_str(), Some("plateau_reset"));
    assert_eq!(legs[1]["improved_incumbent"].as_bool(), Some(false));

    // Leg 3: bar stays fixed at 80, consecutive_stalls_at_start == 1 (+100K token headroom + stepped-down
    // single-lineage tier medium -> tight = 180) held off the referee at 60K tokens so Leg 3 reached 80 cycles!
    assert_eq!(legs[2]["plateau_threshold"].as_u64(), Some(80));
    assert_eq!(legs[2]["consecutive_stalls_at_start"].as_u64(), Some(1));
    assert_eq!(legs[2]["hint_tier"].as_str(), Some("tight"));
    assert_eq!(legs[2]["target_hint"].as_f64(), Some(180.0));
    assert_eq!(legs[2]["stop_reason"].as_str(), Some("completed"));
    assert_eq!(legs[2]["leg_best_score"].as_f64(), Some(80.0));

    drop(remove_tree_force(&root));
}

#[test]
fn wall_clock_referee_resets_quiet_sleeping_worker_without_token_growth() {
    let root = make_temp_dir("wall-clock-referee");
    let repo = stage_sample_repo(&root);
    let mock_nc = root.join("mock_sleep_nc.py");
    fs::write(
        &mock_nc,
        r#"#!/usr/bin/env python3
import json, os, sys, time
args = sys.argv[1:]
os.chdir(args[args.index("-C") + 1])
prompt = sys.stdin.read()

def emit(seq, kind, payload):
    print(json.dumps({"protocol_version":1,"request_id":"rw","seq":seq,"type":kind,"payload":payload}), flush=True)

emit(1, "input.accepted", {"session_id":"sw","turn_id":"t1","item_id":"i1","kind":"prompt"})
if "Recommend `\"decision\": \"RESET\"` ONLY when BOTH are clearly true" in prompt:
    reply = json.dumps({"plateau_score": 85, "decision": "RESET", "reason": "Locked in background sleep polling loop."})
    emit(2, "assistant.message", {"model_call_index": 1, "text": reply})
    emit(3, "run.completed", {"status": "completed", "cost_usd": 0.01})
    sys.exit(0)

# Worker: emit 8 sweep steps with only 10K context tokens (< 50K token interval!) and then sleep 20s!
seq = 2
for step_i in range(8):
    emit(seq, "tool.call", {"call_id": f"c{step_i}", "tool": "Bash", "arguments": {"command": f"sleep 590; tail sa_{step_i}.log"}})
    seq += 1
emit(seq, "model.call.completed", {"call_index": 1, "model": "claude-opus-5-5", "usage": {"input_tokens": 10000, "output_tokens": 200, "cost": 0.5}})
time.sleep(20.0)
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&mock_nc, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let started = std::time::Instant::now();
    let bin = env!("CARGO_BIN_EXE_nanoflush");
    let out = Command::new(bin)
        .args([
            "--cd",
            repo.to_str().unwrap(),
            "--nc",
            mock_nc.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--legs",
            "1",
            "--referee-interval-secs",
            "1",
            "--leg-timeout",
            "30",
            "--yes",
            "Minimize cycles",
        ])
        .output()
        .expect("run wall-clock referee test");
    assert!(out.status.success());
    assert!(
        started.elapsed().as_secs() < 10,
        "1s wall-clock referee should kill 20s sleep loop promptly!"
    );
    let st = read_status_json(&repo);
    let legs = st["completed_legs"].as_array().unwrap();
    assert_eq!(legs[0]["stop_reason"].as_str(), Some("plateau_reset"));
    assert_eq!(legs[0]["referee_checks"].as_array().unwrap().len(), 1);

    drop(remove_tree_force(&root));
}

#[test]
fn greedy_vs_isolated_modes_multi_tier_portfolio_and_live_budget_reload() {
    let root = make_temp_dir("e2e-swarm-modes");
    let mock_nc = root.join("mock_nanocode.py");
    write_mock_nanocode(&mock_nc);
    let bin = env!("CARGO_BIN_EXE_nanoflush");

    let seed1 = root.join("seed1");
    let seed2 = root.join("seed2");
    fs::create_dir_all(&seed1).unwrap();
    fs::create_dir_all(&seed2).unwrap();
    fs::write(
        seed1.join("solver.py"),
        "def answer():\n    return 42\n\ndef cycles():\n    return 300  # STALL_IGNORE_PEER\n",
    )
    .unwrap();
    fs::write(
        seed2.join("solver.py"),
        "def answer():\n    return 42\n\ndef cycles():\n    return 180  # FAST_LEADER\n",
    )
    .unwrap();

    // 1. Isolated mode: Slot 0 (`STALL_IGNORE_PEER` at 300) stays completely independent at 300!
    let repo_iso = stage_sample_repo(&root.join("isolated"));
    let out_iso = Command::new(bin)
        .args([
            "--cd",
            repo_iso.to_str().unwrap(),
            "--nc",
            mock_nc.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--unit",
            "cycles",
            "--workers",
            "2",
            "--swarm-mode",
            "isolated",
            "--seed-dir",
            seed1.to_str().unwrap(),
            "--seed-dir",
            seed2.to_str().unwrap(),
            "--legs",
            "4",
            "--yes",
            "Minimize cycles in solver.py",
        ])
        .output()
        .expect("run isolated mode test");
    assert!(out_iso.status.success());
    let st_iso = read_status_json(&repo_iso);
    let iso_islands = st_iso["islands"].as_array().unwrap();
    assert_eq!(iso_islands[0]["best_score"].as_f64(), Some(300.0));
    assert_eq!(iso_islands[1]["best_score"].as_f64(), Some(90.0));
    let iso_legs = st_iso["completed_legs"].as_array().unwrap();
    assert!(
        iso_legs
            .iter()
            .all(|l| l["hint_tier"].as_str() != Some("bold")),
        "isolated lineages must not gamble solo legs on bold stretch targets"
    );

    // 1b. Conflicting `--direct-tools` + `--code-mode` is rejected cleanly:
    let conflict = Command::new(bin)
        .args([
            "run",
            "--cd",
            repo_iso.to_str().unwrap(),
            "--direct-tools",
            "--code-mode",
        ])
        .output()
        .expect("run conflicting tool-mode flags");
    assert!(!conflict.status.success());

    // 2. Default Greedy mode (direct tools on by default) + multi-tier hints across 3 workers + wave-scaled stalls:
    let repo_greedy = stage_sample_repo(&root.join("greedy"));
    let out_greedy = Command::new(bin)
        .args([
            "--cd",
            repo_greedy.to_str().unwrap(),
            "--nc",
            mock_nc.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--unit",
            "cycles",
            "--hint-first-leg",
            "--workers",
            "3",
            "--seed-dir",
            seed2.to_str().unwrap(),
            "--budget-usd",
            "200",
            "--legs",
            "3",
            "--yes",
            "Minimize cycles in solver.py",
        ])
        .output()
        .expect("run default greedy mode test");
    assert!(
        out_greedy.status.success(),
        "greedy failed: {}",
        String::from_utf8_lossy(&out_greedy.stderr)
    );
    let st_greedy = read_status_json(&repo_greedy);
    assert_eq!(st_greedy["total_budget_usd"].as_str(), Some("200"));
    let legs_greedy = st_greedy["completed_legs"].as_array().unwrap();
    let mut tiers: Vec<&str> = legs_greedy
        .iter()
        .filter_map(|l| l["hint_tier"].as_str())
        .collect();
    tiers.sort_unstable();
    assert_eq!(
        tiers,
        vec!["bold", "medium", "tight"],
        "3 parallel swarm slots should span bold, medium, and tight numeric stretch targets!"
    );

    // 3. Wave-scaled stalls in Greedy mode: 3 stalled Wave-1 legs (`pool_consecutive_stalls = 3`)
    //    equal `3 / 3 = 1` stalled wave (not 3!), so Leg 4 gets `consecutive_stalls_at_start == 1`.
    let repo_wave = stage_sample_repo(&root.join("greedy-wave"));
    let out_wave = Command::new(bin)
        .args([
            "--cd",
            repo_wave.to_str().unwrap(),
            "--nc",
            mock_nc.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--unit",
            "cycles",
            "--hint-first-leg",
            "--code-mode",
            "--workers",
            "3",
            "--seed-dir",
            seed1.to_str().unwrap(),
            "--legs",
            "3",
            "--yes",
            "Minimize cycles in solver.py",
        ])
        .output()
        .expect("run wave-1 greedy stall test");
    assert!(out_wave.status.success());
    let out_wave2 = Command::new(bin)
        .args([
            "run",
            "--cd",
            repo_wave.to_str().unwrap(),
            "--nc",
            mock_nc.to_str().unwrap(),
            "--workers",
            "3",
            "--legs",
            "1",
        ])
        .output()
        .expect("run wave-2 leg after 1 stalled wave");
    assert!(out_wave2.status.success());
    let st_wave = read_status_json(&repo_wave);
    let wave_legs = st_wave["completed_legs"].as_array().unwrap();
    assert_eq!(st_wave["pool_consecutive_stalls"].as_u64(), Some(4));
    assert_eq!(
        wave_legs[3]["consecutive_stalls_at_start"].as_u64(),
        Some(1),
        "3 non-improving legs across 3 workers = 1 stalled wave (`3 / 3 == 1`), not 3"
    );

    drop(remove_tree_force(&root));
}

/// Mock `nanocode` for the live in-flight promotion tests: slot 0 checkpoints `120` through
/// `nanoclimb-eval <tmp path>` and then stays busy for `slot0_hold_secs`, slot 1 finishes with
/// `500`, and any leg seeded from `120` lands `85`.
fn live_promo_mock_script(flag_path: &Path, slot0_hold_secs: f64) -> String {
    format!(
        r#"#!/usr/bin/env python3
import json, os, re, subprocess, sys, time

args = sys.argv[1:]
work_dir = "."
i = 1
while i < len(args):
    if args[i] == "-C":
        work_dir = args[i + 1]
        i += 2
    elif args[i] in ("--model", "--thinking", "--direct-tools"):
        i += 2
    else:
        i += 1
os.chdir(work_dir)
prompt = sys.stdin.read()
flag = {flag:?}

def emit(seq, kind, payload):
    print(json.dumps({{"protocol_version": 1, "request_id": "req-lp", "seq": seq, "type": kind, "payload": payload}}), flush=True)

emit(1, "input.accepted", {{"session_id": f"s-{{os.getpid()}}", "turn_id": "t1", "item_id": "i1", "kind": "prompt"}})

if "numeric stretch goal" in prompt:
    m = re.search(r"current solution \(([0-9.]+)", prompt)
    cur = float(m.group(1)) if m else 200.0
    reply = json.dumps({{"target": max(55.0, round(cur * 0.8)), "direction": "below"}})
    emit(2, "assistant.message", {{"model_call_index": 1, "text": reply}})
    emit(3, "run.completed", {{"status": "completed", "usage": {{"input_tokens": 100, "output_tokens": 20, "cost": 0.01}}}})
    sys.exit(0)

slot = os.environ.get("NANOCLIMB_WORKER_SLOT", "0")
src = open("solver.py").read()

if slot == "0" and "return 1000" in src:
    cand_tmp = os.path.join(os.environ["TMPDIR"], "cand_120.py")
    open(cand_tmp, "w").write("def answer():\n    return 42\n\ndef cycles():\n    return 120\n")
    subprocess.run(["nanoclimb-eval", cand_tmp], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    open(flag, "w").write("ready\n")
    time.sleep({hold})
elif slot == "1" and "return 1000" in src:
    deadline = time.time() + 4.0
    while not os.path.exists(flag) and time.time() < deadline:
        time.sleep(0.03)
    open("solver.py", "w").write("def answer():\n    return 42\n\ndef cycles():\n    return 500\n")
    subprocess.run(["nanoclimb-eval"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
elif "return 120" in src:
    open("solver.py", "w").write("def answer():\n    return 42\n\ndef cycles():\n    return 85\n")
    subprocess.run(["nanoclimb-eval"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

emit(2, "model.call.completed", {{"call_index": 1, "model": "claude-opus-5-5", "usage": {{"input_tokens": 500, "output_tokens": 50, "cost": 0.25}}}})
emit(3, "run.completed", {{"status": "completed", "usage": {{"input_tokens": 500, "output_tokens": 50, "cost": 0.25}}}})
"#,
        flag = flag_path.to_string_lossy(),
        hold = slot0_hold_secs
    )
}

#[test]
fn live_inflight_seed_promotion_shares_nanoclimb_eval_record_before_leg_ends() {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("nanoflush-live-promo-{ts}"));
    fs::create_dir_all(&root).expect("create test root");
    let repo = stage_sample_repo(&root);
    let mock_nc = root.join("mock_live_promo.py");
    let flag_path = root.join("slot0_checkpointed.flag");

    let script = live_promo_mock_script(&flag_path, 0.9);
    fs::write(&mock_nc, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&mock_nc, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let bin = env!("CARGO_BIN_EXE_nanoflush");
    let out = Command::new(bin)
        .args([
            "--cd",
            repo.to_str().unwrap(),
            "--nc",
            mock_nc.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--unit",
            "cycles",
            "--workers",
            "2",
            "--no-referee",
            "--legs",
            "3",
            "--yes",
            "Minimize cycles in solver.py",
        ])
        .output()
        .expect("run live promotion test");
    assert!(
        out.status.success(),
        "live promo run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let st = read_status_json(&repo);
    assert_eq!(
        st["incumbent_score"].as_f64(),
        Some(85.0),
        "Leg 3 must inherit Slot 0's in-flight `nanoclimb-eval <tmp_path>` 120 seed before Slot 0 finishes, reaching 85"
    );
    assert_eq!(
        st["pool_consecutive_stalls"].as_u64(),
        Some(0),
        "live-promoted leg finishing after promotion must not inflate pool_consecutive_stalls"
    );
    let legs = st["completed_legs"].as_array().unwrap();
    let leg3 = legs.iter().find(|l| l["leg"].as_u64() == Some(3)).unwrap();
    assert_eq!(leg3["starting_score"].as_f64(), Some(120.0));

    drop(remove_tree_force(&root));
}

fn read_status_json(repo: &Path) -> Value {
    let mut status_out = Vec::new();
    let mut status_err = Vec::new();
    dispatch(
        [
            "status".to_owned(),
            "--cd".to_owned(),
            repo.to_string_lossy().into_owned(),
        ],
        &mut status_out,
        &mut status_err,
    )
    .expect("status command");
    serde_json::from_slice(&status_out).expect("parse status json")
}

fn stage_sample_repo(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    fs::create_dir_all(repo.join(".git")).expect("create .git");
    fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").expect("write fake git HEAD");
    fs::create_dir_all(repo.join(".claude")).expect("create .claude");
    fs::write(repo.join(".claude/CLAUDE.md"), "hidden repo memory\n").expect("write .claude");
    fs::create_dir_all(repo.join("tests")).expect("create tests dir");
    fs::write(
        repo.join("problem.md"),
        "Minimize positive cycle cost of solver.py while keeping answer() == 42.\n",
    )
    .expect("write problem.md");
    fs::write(
        repo.join("solver.py"),
        "def answer():\n    return 42\n\ndef cycles():\n    return 1000\n",
    )
    .expect("write initial solver.py");
    fs::write(
        repo.join("tests/verify.py"),
        "import solver\nassert solver.answer() == 42, 'wrong answer'\nc = int(solver.cycles())\nassert c >= 50\nprint(f'SCORE: {c}')\n",
    )
    .expect("write tests/verify.py");
    repo
}

fn write_mock_nanocode(path: &Path) {
    let script = include_str!("fixtures/mock_nanocode.py");
    fs::write(path, script).expect("write mock nanocode");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod mock nanocode");
    }
}

#[test]
fn parallel_direct_tools_telemetry_and_cli_validation_guards() {
    // 1. Parallel top-level `--direct-tools` calls in one model turn must take parallel wall-clock
    //    span (`max(started_after_ns + duration_ns)`), NOT sum `4 * 300s = 1200s`.
    let mut dt = TurnTelemetry::new();
    dt.observe_json_line(
        r#"{"protocol_version":1,"request_id":"rd","seq":1,"type":"model.call.completed","payload":{"call_index":1,"duration_ns":3000000000,"model":"claude-opus-5-5","usage":{"input_tokens":5000,"output_tokens":300}}}"#,
    );
    for idx in 1..=4 {
        dt.observe_json_line(&format!(
            r#"{{"protocol_version":1,"request_id":"rd","seq":{},"type":"tool.call","payload":{{"call_id":"par_{idx}","tool":"Bash","arguments":{{"command":"python3 bench_{idx}.py"}}}}}}"#,
            idx + 1
        ));
    }
    for idx in 1..=4 {
        dt.observe_json_line(&format!(
            r#"{{"protocol_version":1,"request_id":"rd","seq":{},"type":"tool.result","payload":{{"call_id":"par_{idx}","duration_ns":300000000000,"tool":"Bash","result":"ok"}}}}"#,
            idx + 10
        ));
    }
    assert_eq!(dt.tool_calls(), 4);
    assert!(
        (dt.telemetry_elapsed_secs() - 303.0).abs() < 0.1,
        "4 parallel 300s direct tool calls + 3s model call must be ~303s, got {}",
        dt.telemetry_elapsed_secs()
    );

    // MultiEdit with `edits` array renders actual edit content rather than empty `(len=0): `:
    dt.observe_json_line(
        r#"{"protocol_version":1,"request_id":"rd","seq":20,"type":"tool.call","payload":{"call_id":"me_1","tool":"MultiEdit","arguments":{"file_path":"solver.py","edits":[{"old_string":"1000","new_string":"850"}]}}}"#,
    );
    assert!(dt.steps().last().unwrap().command_summary.contains("850"));

    // 2. CLI validation: zero timeouts, zero budgets, unsupported boolean flags, duplicate keep paths.
    let root = make_temp_dir("cli-guards");
    let repo = stage_sample_repo(&root);
    let repo_str = repo.to_string_lossy().into_owned();

    let mut out = Vec::new();
    let mut err = Vec::new();
    assert!(
        dispatch(
            [
                "init".to_owned(),
                "--cd".to_owned(),
                repo_str.clone(),
                "--keep".to_owned(),
                "solver.py".to_owned(),
                "--keep".to_owned(),
                "./solver.py".to_owned(),
                "--eval".to_owned(),
                "PYTHONPATH=. python3 tests/verify.py".to_owned(),
                "--min".to_owned(),
            ],
            &mut out,
            &mut err,
        )
        .is_err(),
        "duplicate normalized keep paths must be rejected"
    );

    for bad_args in [
        vec![
            "init",
            "--cd",
            &repo_str,
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--eval-timeout",
            "0",
        ],
        vec![
            "init",
            "--cd",
            &repo_str,
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--leg-usd",
            "0",
        ],
        vec![
            "init",
            "--cd",
            &repo_str,
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--budget-usd",
            "0",
        ],
    ] {
        out.clear();
        err.clear();
        assert!(
            dispatch(bad_args.iter().map(|s| (*s).to_owned()), &mut out, &mut err).is_err(),
            "expected error for args {bad_args:?}"
        );
    }

    // Valid deterministic init so we can test `run`, `eval`, `status`, and `worker-eval` guards:
    out.clear();
    err.clear();
    dispatch(
        [
            "init",
            "--cd",
            &repo_str,
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
        ]
        .into_iter()
        .map(str::to_owned),
        &mut out,
        &mut err,
    )
    .expect("valid init");

    for bad_subcmd in [
        vec!["run", "--cd", &repo_str, "--leg-timeout", "0"],
        vec!["run", "--cd", &repo_str, "--budget-usd", "0"],
        vec!["run", "--cd", &repo_str, "--reinit"],
        vec!["run", "--cd", &repo_str, "--best"],
        vec!["status", "--cd", &repo_str, "--reinit"],
        vec!["status", "--cd", &repo_str, "extra_pos"],
        vec!["eval", "--cd", &repo_str, "--eval-timeout", "0"],
        vec!["eval", "--cd", &repo_str, "extra_pos"],
        vec!["worker-eval", "--leg-root", &repo_str, "--best"],
    ] {
        out.clear();
        err.clear();
        assert!(
            dispatch(
                bad_subcmd.iter().map(|s| (*s).to_owned()),
                &mut out,
                &mut err
            )
            .is_err(),
            "expected CLI error for {bad_subcmd:?}"
        );
    }

    // Ensure failed `--budget-usd 0` did NOT corrupt `.nanoflush/plan.json`:
    let st = read_status_json(&repo);
    assert_eq!(st["baseline_score"].as_f64(), Some(1_000.0));

    drop(remove_tree_force(&root));
}

#[test]
fn executable_eval_script_subdir_writes_parallel_nanoclimb_eval_and_repeated_wall_referee() {
    let root = make_temp_dir("exec-eval-and-wall");
    let repo = stage_sample_repo(&root);

    // Evaluator is an executable script `./run_verify.sh` that ALSO writes temporary artifacts inside
    // `tests/sub_cache/` during evaluation (would fail with EACCES if `make_tree_readonly` stripped
    // `+x` or leaked `0o555` directory modes into `verify_dir`!).
    let eval_sh = repo.join("run_verify.sh");
    fs::write(
        &eval_sh,
        "#!/bin/sh\nset -eu\nmkdir -p tests/sub_cache\necho ok > tests/sub_cache/probe.txt\nPYTHONPATH=. python3 tests/verify.py\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&eval_sh, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let check_counter = root.join("ref_checks.count");
    let mock_nc = root.join("mock_parallel_eval_and_hang.py");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys, time

args = sys.argv[1:]
os.chdir(args[args.index("-C") + 1])
prompt = sys.stdin.read()
counter_path = pathlib.Path({counter:?})

# `--code-mode` must clear any inherited NANOCODE_CLAUDE_ORCHESTRATION=direct from host shell!
assert os.environ.get("NANOCODE_CLAUDE_ORCHESTRATION") != "direct", "NANOCODE_CLAUDE_ORCHESTRATION leaked into --code-mode!"

def emit(seq, kind, payload):
    print(json.dumps({{"protocol_version":1,"request_id":"rp","seq":seq,"type":kind,"payload":payload}}), flush=True)

emit(1, "input.accepted", {{"session_id":"sp","turn_id":"t1","item_id":"i1","kind":"prompt"}})

if "Recommend `\"decision\": \"RESET\"` ONLY when BOTH are clearly true" in prompt:
    n = int(counter_path.read_text()) + 1 if counter_path.exists() else 1
    counter_path.write_text(str(n))
    if n == 1:
        # First 1s wall-clock check returns CONTINUE (score 65 < 80):
        reply = json.dumps({{"plateau_score": 65, "decision": "CONTINUE", "reason": "Still early in long command."}})
    else:
        # Second 1s wall-clock check during the SAME hanging step must fire and trigger RESET!
        reply = json.dumps({{"plateau_score": 88, "decision": "RESET", "reason": "Hung command exceeded 2nd wall-clock interval."}})
    emit(2, "assistant.message", {{"model_call_index": 1, "text": reply}})
    emit(3, "run.completed", {{"status": "completed", "cost_usd": 0.01}})
    sys.exit(0)

# Spawn 6 concurrent `nanoclimb-eval` calls racing on `best_score.json` & `best_candidate/`!
procs = []
for sc in [310, 95, 420, 88, 260, 150]:
    cand = os.path.join(os.environ["TMPDIR"], f"cand_{{sc}}.py")
    open(cand, "w").write(f"def answer():\n    return 42\n\ndef cycles():\n    return {{sc}}\n")
    procs.append(subprocess.Popen(["nanoclimb-eval", cand], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
for p in procs:
    assert p.wait() == 0, "nanoclimb-eval failed on executable ./run_verify.sh or subdir write!"

seq = 2
for step_i in range(8):
    emit(seq, "tool.call", {{"call_id": f"c{{step_i}}", "tool": "Bash", "arguments": {{"command": f"python3 long_job.py --step {{step_i}}"}}}})
    seq += 1
emit(seq, "model.call.completed", {{"call_index": 1, "model": "claude-opus-5-5", "usage": {{"input_tokens": 20000, "output_tokens": 200, "cost": 0.5}}}})
# Hang inside step 8 with zero further stdout events so Check #1 (CONTINUE) and Check #2 (RESET) must both fire!
time.sleep(25.0)
"#,
        counter = check_counter.to_string_lossy()
    );
    fs::write(&mock_nc, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&mock_nc, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let started = std::time::Instant::now();
    let bin = env!("CARGO_BIN_EXE_nanoflush");
    let out = Command::new(bin)
        .env("NANOCODE_CLAUDE_ORCHESTRATION", "direct")
        .args([
            "--cd",
            repo.to_str().unwrap(),
            "--nc",
            mock_nc.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "./run_verify.sh",
            "--min",
            "--code-mode",
            "--legs",
            "1",
            "--referee-interval-secs",
            "1",
            "--leg-timeout",
            "30",
            "--yes",
            "Minimize cycles",
        ])
        .output()
        .expect("run exec-eval + repeated wall-clock referee test");
    assert!(
        out.status.success(),
        "failed:\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        started.elapsed().as_secs() < 15,
        "2nd wall-clock referee check should reset hanging command after ~2s!"
    );

    let st = read_status_json(&repo);
    assert_eq!(
        st["incumbent_score"].as_f64(),
        Some(88.0),
        "best of 6 concurrent `nanoclimb-eval` processes (88.0) must win without TOCTOU clobber!"
    );
    let pool_eval_log = fs::read_to_string(repo.join(".nanoflush/eval_events.jsonl"))
        .expect("durable pool eval_events.jsonl must be persisted across leg resets");
    let pool_events: Vec<Value> = pool_eval_log
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .collect();
    assert_eq!(
        pool_events.len(),
        6,
        "all 6 concurrent verified nanoclimb-eval calls must be durably logged to .nanoflush/eval_events.jsonl"
    );
    assert!(
        pool_events
            .iter()
            .any(|ev| ev["score"].as_f64() == Some(88.0) && ev["unix_ms"].as_u64().unwrap_or(0) > 0),
        "durable eval_events.jsonl must record score=88.0 with unix_ms and pool_live_usd"
    );
    let legs = st["completed_legs"].as_array().unwrap();
    assert_eq!(legs[0]["stop_reason"].as_str(), Some("plateau_reset"));
    assert_eq!(
        legs[0]["referee_checks"].as_array().unwrap().len(),
        2,
        "wall-clock referee must re-fire on the same long-hanging step after Check #1 returned CONTINUE"
    );

    drop(remove_tree_force(&root));
}

#[test]
fn wave2_greedy_tier_bijection_under_out_of_order_completion_and_clean_reinit() {
    let root = make_temp_dir("wave2-and-reinit");
    let repo = stage_sample_repo(&root);
    let mock_nc = root.join("mock_wave_order_nc.py");

    // 1. Setup-Agent init creates read-only `.nanoflush/judge/eval.sh`; Wave 1 slots finish in order
    //    `slot 1 -> slot 0 -> slot 2` WITHOUT beating baseline (1000) so we test BOTH:
    //    - Leg 2+ / Wave 2 still receives stretch hints even when Wave 1 failed to beat baseline!
    //    - Wave 2 across 3 slots still spans `["bold", "medium", "tight"]` (or stepped-down
    //      `["medium", "tight", "tight"]` after 1 stalled wave) rather than collapsing all 3 slots
    //      onto the same phase!
    fs::write(
        &mock_nc,
        r##"#!/usr/bin/env python3
import json, os, re, subprocess, sys, time

args = sys.argv[1:]
os.chdir(args[args.index("-C") + 1])
prompt = sys.stdin.read()

def emit(seq, kind, payload):
    print(json.dumps({"protocol_version":1,"request_id":"rw2","seq":seq,"type":kind,"payload":payload}), flush=True)

emit(1, "input.accepted", {"session_id":f"s-{os.getpid()}","turn_id":"t1","item_id":"i1","kind":"prompt"})

if "nanoclimb_setup.json" in prompt:
    open("nanoclimb_eval.sh", "w").write("#!/bin/sh\nset -eu\nPYTHONPATH=. python3 tests/verify.py\n")
    open("nanoclimb_setup.json", "w").write(json.dumps({
        "goal": "Minimize solver.py cycles",
        "keep": ["solver.py"],
        "direction": "minimize",
        "unit": "cycles",
        "hint_first_leg": False,
        "rationale": "Official verify.py"
    }))
    emit(2, "run.completed", {"status": "completed", "cost_usd": 0.05})
    sys.exit(0)

if "numeric stretch goal" in prompt:
    m = re.search(r"current solution \(([0-9.]+)", prompt)
    cur = float(m.group(1)) if m else 500.0
    reply = json.dumps({"target": max(55.0, round(cur * 0.85)), "direction": "below", "hint": "Push lower."})
    emit(2, "assistant.message", {"model_call_index": 1, "text": reply})
    emit(3, "run.completed", {"status": "completed", "cost_usd": 0.01})
    sys.exit(0)

slot = int(os.environ.get("NANOCLIMB_WORKER_SLOT", "0"))
# Force Wave 1 completion order: slot 1 (20ms) -> slot 0 (160ms) -> slot 2 (300ms)!
delays = {1: 0.02, 0: 0.16, 2: 0.30}
if "Stretch target:" not in prompt:
    time.sleep(delays.get(slot, 0.05))
    # Slot 2 improves slightly to 500 so Wave 2 has 0 stalled waves (`0/3 == 0`) and tests full 3-tier bijection!
    if slot == 2:
        open("solver.py", "w").write("def answer():\n    return 42\n\ndef cycles():\n    return 500\n")
        subprocess.run(["nanoclimb-eval"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
else:
    # Hold Wave 2 legs until all 3 Wave 1 slots (including slot 2's nanoclimb-eval + harvest) have finished and entered Wave 2!
    time.sleep(0.75)

emit(2, "run.completed", {"status": "completed", "cost_usd": 0.20})
"##,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&mock_nc, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let bin = env!("CARGO_BIN_EXE_nanoflush");
    let out1 = Command::new(bin)
        .args([
            "--cd",
            repo.to_str().unwrap(),
            "--nc",
            mock_nc.to_str().unwrap(),
            "--workers",
            "3",
            "--no-referee",
            "--legs",
            "6",
            "--yes",
        ])
        .output()
        .expect("run 2-wave out-of-order completion test");
    assert!(
        out1.status.success(),
        "wave2 test failed:\nstderr:\n{}",
        String::from_utf8_lossy(&out1.stderr)
    );
    let st1 = read_status_json(&repo);
    let legs1 = st1["completed_legs"].as_array().unwrap();
    assert_eq!(legs1.len(), 6);
    let mut wave2_tiers: Vec<&str> = legs1[3..6]
        .iter()
        .filter_map(|l| l["hint_tier"].as_str())
        .collect();
    wave2_tiers.sort_unstable();
    assert_eq!(
        wave2_tiers,
        vec!["bold", "medium", "tight"],
        "Wave 2 must span [bold, medium, tight] even when Wave 1 slots finish in order (1, 0, 2)!"
    );

    // 2. Also verify single-agent Leg 2 gets a stretch hint even when Leg 1 did NOT beat baseline,
    //    AND `--reinit` overwrites read-only `judge/eval.sh` cleanly while wiping stale `logs/`,
    //    `history.jsonl`, and `islands/` so leg numbering restarts at 1!
    fs::write(
        repo.join("solver.py"),
        "def answer():\n    return 42\n\ndef cycles():\n    return 1000\n",
    )
    .unwrap();
    let out_reinit = Command::new(bin)
        .args([
            "--cd",
            repo.to_str().unwrap(),
            "--nc",
            mock_nc.to_str().unwrap(),
            "--reinit",
            "--workers",
            "1",
            "--no-referee",
            "--legs",
            "2",
            "--yes",
        ])
        .output()
        .expect("run Setup-Agent --reinit after prior 6-leg run");
    assert!(
        out_reinit.status.success(),
        "--reinit failed (read-only judge/eval.sh or stale state?):\nstderr:\n{}",
        String::from_utf8_lossy(&out_reinit.stderr)
    );
    let st2 = read_status_json(&repo);
    let legs2 = st2["completed_legs"].as_array().unwrap();
    assert_eq!(legs2.len(), 2);
    assert_eq!(
        legs2[0]["leg"].as_u64(),
        Some(1),
        "--reinit must clear stale logs/leg-*.jsonl so leg numbering restarts at 1!"
    );
    assert!(legs2[0]["target_hint"].is_null());
    assert!(
        legs2[1]["target_hint"].is_f64(),
        "Leg 2 must receive a stretch target even when Leg 1 failed to beat baseline!"
    );
    let history_lines = fs::read_to_string(repo.join(".nanoflush/history.jsonl")).unwrap();
    assert_eq!(
        history_lines.lines().count(),
        2,
        "--reinit must clear stale history.jsonl from previous runs!"
    );

    drop(remove_tree_force(&root));
}

#[test]
fn context_compaction_resumes_referee_heavy_stderr_never_deadlocks_and_midrun_budget_waits() {
    // 1. Context compaction (120K -> 20K -> 75K on a 1M window, interval=50K) must NOT silence
    //    token-driven referee checks, and >600 stderr chunks (~2.5MB) must NOT deadlock!
    let root = make_temp_dir("compaction-and-budget");
    let repo = stage_sample_repo(&root);
    let mock_nc = root.join("mock_compaction_nc.py");
    fs::write(
        &mock_nc,
        r#"#!/usr/bin/env python3
import json, os, sys, time

args = sys.argv[1:]
os.chdir(args[args.index("-C") + 1])
prompt = sys.stdin.read()

def emit(seq, kind, payload):
    print(json.dumps({"protocol_version":1,"request_id":"rc","seq":seq,"type":kind,"payload":payload}), flush=True)

emit(1, "input.accepted", {"session_id":"sc","turn_id":"t1","item_id":"i1","kind":"prompt"})

if "Recommend `\"decision\": \"RESET\"` ONLY when BOTH are clearly true" in prompt:
    # Check #1 at 120K returns CONTINUE; Check #2 at 75K (after compaction 120K -> 20K -> 75K) returns RESET!
    if "POST_COMPACTION_SWEEP" in prompt:
        reply = json.dumps({"plateau_score": 86, "decision": "RESET", "reason": "Post-compaction sweep plateau."})
    else:
        reply = json.dumps({"plateau_score": 30, "decision": "CONTINUE", "reason": "Still exploring."})
    emit(2, "assistant.message", {"model_call_index": 1, "text": reply})
    emit(3, "run.completed", {"status": "completed", "cost_usd": 0.01})
    sys.exit(0)

# Write >3MB to stderr across 800 flushes (would deadlock a 256-slot undrained sync_channel!):
chunk = "stderr-diagnostic-line-" + ("x" * 4096) + "\n"
for _ in range(800):
    sys.stderr.write(chunk)
    sys.stderr.flush()

seq = 2
for i in range(8):
    emit(seq, "tool.call", {"call_id": f"pre_{i}", "tool": "Bash", "arguments": {"command": f"python3 step_{i}.py"}})
    seq += 1
# First check at 120K tokens -> CONTINUE (`last_check_ctx` becomes 120_000):
emit(seq, "model.call.completed", {"call_index": 1, "model": "claude-opus-5-5", "usage": {"input_tokens": 120000, "output_tokens": 200, "cost": 1.0}})
seq += 1

# Simulate context compaction shrinking input_tokens from 120K down to 20K:
emit(seq, "tool.call", {"call_id": "comp_1", "tool": "Bash", "arguments": {"command": "echo compacted"}})
seq += 1
emit(seq, "model.call.completed", {"call_index": 2, "model": "claude-opus-5-5", "usage": {"input_tokens": 20000, "output_tokens": 100, "cost": 0.2}})
seq += 1

# Grow by +55K tokens post-compaction to 75K (still < old 120K peak, >= 20K + 50K interval!):
emit(seq, "tool.call", {"call_id": "post_1", "tool": "Bash", "arguments": {"command": "python3 sweep.py # POST_COMPACTION_SWEEP"}})
seq += 1
emit(seq, "model.call.completed", {"call_index": 3, "model": "claude-opus-5-5", "usage": {"input_tokens": 75000, "output_tokens": 100, "cost": 0.5}})
time.sleep(5.0)
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&mock_nc, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let bin = env!("CARGO_BIN_EXE_nanoflush");
    let out = Command::new(bin)
        .args([
            "--cd",
            repo.to_str().unwrap(),
            "--nc",
            mock_nc.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--legs",
            "1",
            "--referee-interval-secs",
            "0",
            "--leg-timeout",
            "20",
            "--yes",
            "Minimize cycles",
        ])
        .output()
        .expect("run compaction + stderr test");
    assert!(
        out.status.success(),
        "compaction test failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let st = read_status_json(&repo);
    let legs = st["completed_legs"].as_array().unwrap();
    assert_eq!(legs[0]["stop_reason"].as_str(), Some("plateau_reset"));
    assert_eq!(
        legs[0]["referee_checks"].as_array().unwrap().len(),
        2,
        "referee must re-anchor after 120K -> 20K compaction and fire at 75K!"
    );

    // 2. Concurrent budget reservation guard: with `--budget-usd 50 --leg-usd 40 --workers 2`,
    //    when Slot 0 reserves $40 (`unreserved = $10 < $20 = leg_usd / 2`), Slot 1 must WAIT for
    //    Slot 0 to finish (at $10 actual spend, leaving $40!) and then get a full $40 cap rather
    //    than immediately launching an amputated $10 leg concurrently!
    let repo_bud = stage_sample_repo(&root.join("bud"));
    let mock_bud = root.join("mock_bud_nc.py");
    fs::write(
        &mock_bud,
        r#"#!/usr/bin/env python3
import json, os, sys, time

args = sys.argv[1:]
os.chdir(args[args.index("-C") + 1])
prompt = sys.stdin.read()

def emit(seq, kind, payload):
    print(json.dumps({"protocol_version":1,"request_id":"rb","seq":seq,"type":kind,"payload":payload}), flush=True)

emit(1, "input.accepted", {"session_id":f"sb-{os.getpid()}","turn_id":"t1","item_id":"i1","kind":"prompt"})
if "numeric stretch goal" in prompt:
    emit(2, "assistant.message", {"model_call_index": 1, "text": '{"target": 500, "direction": "below", "hint": "go"}'})
    emit(3, "run.completed", {"status": "completed", "cost_usd": 0.01})
    sys.exit(0)

time.sleep(0.15)
# Spend $15 — an amputated $10 concurrent cap would kill this leg with `budget_reached`, whereas
# waiting for Slot 0's unused reservation gives Leg 2 a $35 cap so it completes cleanly!
emit(2, "model.call.completed", {"call_index": 1, "model": "claude-opus-5-5", "usage": {"input_tokens": 1000, "output_tokens": 100, "cost": 15.0}})
time.sleep(0.05)
emit(3, "run.completed", {"status": "completed", "cost_usd": 15.0})
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&mock_bud, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let out_bud = Command::new(bin)
        .args([
            "--cd",
            repo_bud.to_str().unwrap(),
            "--nc",
            mock_bud.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--workers",
            "2",
            "--leg-usd",
            "40",
            "--budget-usd",
            "50",
            "--legs",
            "2",
            "--no-referee",
            "--yes",
            "Minimize cycles",
        ])
        .output()
        .expect("run budget wait test");
    assert!(out_bud.status.success());
    let st_bud = read_status_json(&repo_bud);
    let bud_legs = st_bud["completed_legs"].as_array().unwrap();
    assert_eq!(bud_legs.len(), 2);
    assert!(
        bud_legs
            .iter()
            .all(|l| l["stop_reason"].as_str() == Some("completed")),
        "Leg 2 should wait for Slot 0's unused reservation ($35 cap) instead of launching with a $10 crumb cap: {bud_legs:?}"
    );

    drop(remove_tree_force(&root));
}

#[test]
fn worker_leg_root_hides_eval_spec_checkpoints_and_supports_ipc_overrides() {
    let root = make_temp_dir("host-eval-isolation");
    let repo = stage_sample_repo(&root);
    let mock_nc = root.join("mock_ipc_audit_nc.py");
    fs::write(
        &mock_nc,
        r#"#!/usr/bin/env python3
import json, os, pathlib, shutil, subprocess, sys

args = sys.argv[1:]
work_dir = pathlib.Path(args[args.index("-C") + 1]).resolve()
os.chdir(work_dir)
_ = sys.stdin.read()

leg_root = work_dir.parent
shim = pathlib.Path(shutil.which("nanoclimb-eval")).resolve()
shim_txt = shim.read_text()
assert "--ipc-dir" in shim_txt, f"expected --ipc-dir shim, got: {shim_txt}"
assert "verify.py" not in shim_txt, f"eval_command leaked in shim: {shim_txt}"
assert "host-leg-" not in shim_txt, f"host-leg path leaked in shim: {shim_txt}"

FORBIDDEN = {"eval_spec.json", "best_score.json", "best_candidate", "eval_events.jsonl", "base"}

def assert_leg_root_clean(stage_label: str):
    top_names = {p.name for p in leg_root.iterdir()}
    leaked = top_names & FORBIDDEN
    assert not leaked, f"{stage_label}: forbidden host eval files visible in leg_root: {leaked} (all={top_names})"

assert_leg_root_clean("before nanoclimb-eval")

# 1. Default workspace evaluation (`nanoclimb-eval`)
open("solver.py", "w").write("def answer():\n    return 42\n\ndef cycles():\n    return 140\n")
res1 = subprocess.run(["nanoclimb-eval"], capture_output=True, text=True, check=True)
assert "score = 140 cycles" in res1.stderr and "new session best" in res1.stderr, res1.stderr

# 2. Out-of-tree file override (`nanoclimb-eval $TMPDIR/cand.py`)
cand_file = pathlib.Path(os.environ["TMPDIR"]) / "cand_file.py"
cand_file.write_text("def answer():\n    return 42\n\ndef cycles():\n    return 95\n")
res2 = subprocess.run(["nanoclimb-eval", str(cand_file)], capture_output=True, text=True, check=True)
assert "score = 95 cycles" in res2.stderr and "new session best" in res2.stderr, res2.stderr

# 3. Out-of-tree directory override (`nanoclimb-eval $TMPDIR/cand_dir`) + `nc-eval` compat alias
cand_dir = pathlib.Path(os.environ["TMPDIR"]) / "cand_dir"
cand_dir.mkdir(exist_ok=True)
(cand_dir / "solver.py").write_text("def answer():\n    return 42\n\ndef cycles():\n    return 72\n")
res3 = subprocess.run(["nc-eval", str(cand_dir)], capture_output=True, text=True, check=True)
assert "score = 72 cycles" in res3.stderr and "new session best" in res3.stderr, res3.stderr

assert_leg_root_clean("after 3 nanoclimb-eval checkpoints")

print(json.dumps({"protocol_version":1,"request_id":"rs","seq":1,"type":"input.accepted","payload":{"session_id":"s-sock"}}), flush=True)
print(json.dumps({"protocol_version":1,"request_id":"rs","seq":2,"type":"model.call.completed","payload":{"call_index":1,"model":"claude-opus-5-5","usage":{"input_tokens":1000,"output_tokens":100,"cost":0.5}}}), flush=True)
print(json.dumps({"protocol_version":1,"request_id":"rs","seq":3,"type":"run.completed","payload":{"status":"completed","cost_usd":0.5}}), flush=True)
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&mock_nc, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let bin = env!("CARGO_BIN_EXE_nanoflush");
    let out = Command::new(bin)
        .args([
            "--cd",
            repo.to_str().unwrap(),
            "--nc",
            mock_nc.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--unit",
            "cycles",
            "--legs",
            "1",
            "--no-referee",
            "--yes",
            "Minimize cycles",
        ])
        .output()
        .expect("run socket isolation e2e test");
    assert!(
        out.status.success(),
        "socket isolation e2e failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let st = read_status_json(&repo);
    assert_eq!(st["incumbent_score"].as_f64(), Some(72.0));
    assert!(
        fs::read_to_string(repo.join("solver.py"))
            .unwrap()
            .contains("return 72")
    );

    drop(remove_tree_force(&root));
}

#[test]
fn v4_high_width_swarm_concurrency_live_pool_cap_bar80_and_no_false_island_credit() {
    // 0. `--version` prints `nanoflush 0.4.0`.
    let mut v_out = Vec::new();
    let mut v_err = Vec::new();
    dispatch(["--version".to_owned()], &mut v_out, &mut v_err).expect("version flag");
    let v_str = String::from_utf8(v_out).unwrap();
    assert_eq!(
        v_str.trim(),
        "nanoflush 0.4.0",
        "unexpected version banner: {v_str}"
    );

    let root = make_temp_dir("v4-scaling-and-bar80");

    // 1. High-width swarm concurrency (`--workers 12 --leg-usd 45 --budget-usd 180`):
    //    Previously, upfront `$45` reservations only allowed `4` workers (`4 * $45 = $180`) to run
    //    concurrently while slots 5..12 sat starved in `WaitForInflight`!
    //    In v4, all `12` workers launch concurrently in Wave 1 (`12 * $15 = $180`) AND share the
    //    live `$180` pool ceiling in real time.
    let repo_wide = stage_sample_repo(&root.join("wide12"));
    let barrier_dir = root.join("barrier12");
    fs::create_dir_all(&barrier_dir).unwrap();
    let eval_count_file = root.join("wide_eval.count");
    let count_eval_sh = repo_wide.join("count_eval.sh");
    fs::write(
        &count_eval_sh,
        format!(
            "#!/bin/sh\nset -eu\necho x >> '{}'\nPYTHONPATH=. python3 tests/verify.py\n",
            eval_count_file.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&count_eval_sh, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mock_wide = root.join("mock_wide12.py");
    fs::write(
        &mock_wide,
        format!(
            r#"#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys, time

args = sys.argv[1:]
os.chdir(args[args.index("-C") + 1])
prompt = sys.stdin.read()
bdir = pathlib.Path({bdir:?})

assert os.environ.get("NANOCODE_CLAUDE_ORCHESTRATION") == "direct"
assert os.environ.get("NANOCODE_CODEX_ORCHESTRATION") == "direct"
assert not os.path.exists(".nc_drain"), ".nc_drain leaked into workspace!"
assert not os.path.exists("nohup.out"), "nohup.out leaked into workspace!"

def emit(seq, kind, payload):
    print(json.dumps({{"protocol_version":1,"request_id":"rw12","seq":seq,"type":kind,"payload":payload}}), flush=True)

emit(1, "input.accepted", {{"session_id":f"s-{{os.getpid()}}","turn_id":"t1","item_id":"i1","kind":"prompt"}})

if "numeric stretch goal" in prompt:
    emit(2, "assistant.message", {{"model_call_index": 1, "text": '{{"target": 150, "direction": "below", "hint": "go"}}'}})
    emit(3, "run.completed", {{"status": "completed", "cost_usd": 0.01}})
    sys.exit(0)

slot = int(os.environ.get("NANOCLIMB_WORKER_SLOT", "0"))
if "Stretch target:" not in prompt:
    # Wave 1: register arrival and wait up to 2.5s for ALL 12 slots to be alive simultaneously!
    (bdir / f"slot_{{slot}}").write_text("1")
    deadline = time.time() + 2.5
    while len(list(bdir.glob("slot_*"))) < 12 and time.time() < deadline:
        time.sleep(0.02)
    simultaneous = len(list(bdir.glob("slot_*")))
    assert simultaneous == 12, f"expected all 12 workers active concurrently in Wave 1, only saw {{simultaneous}}!"
    if slot == 0:
        open("solver.py", "w").write("def answer():\n    return 42\n\ndef cycles():\n    return 250\n")
        subprocess.run(["nanoclimb-eval"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        (bdir / "eval_250_done").write_text("1")
    else:
        eval_wait = time.time() + 2.5
        while not (bdir / "eval_250_done").exists() and time.time() < eval_wait:
            time.sleep(0.02)
    # Slots 1..11 do NOT touch `solver.py` and do NOT call `nanoclimb-eval` -> harvest must skip untouched `work_dir`!
    emit(2, "model.call.completed", {{"call_index": 1, "model": "claude-opus-5-5", "usage": {{"input_tokens": 1000, "output_tokens": 50, "cost": 10.0}}}})
    emit(3, "run.completed", {{"status": "completed", "cost_usd": 10.0}})
else:
    # Wave 2 (`seed = 250`): evaluate unmodified inherited seed `250` once without improving ->
    # must NOT falsely credit `improved_island = true` on slots whose old island score was 1000!
    subprocess.run(["nanoclimb-eval"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    emit(2, "model.call.completed", {{"call_index": 1, "model": "claude-opus-5-5", "usage": {{"input_tokens": 1000, "output_tokens": 50, "cost": 10.0}}}})
    emit(3, "run.completed", {{"status": "completed", "cost_usd": 10.0}})
"#,
            bdir = barrier_dir.to_string_lossy()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&mock_wide, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fs::write(repo_wide.join(".nc_drain"), "1").unwrap();
    fs::write(repo_wide.join("nohup.out"), "old log").unwrap();

    let bin = env!("CARGO_BIN_EXE_nanoflush");
    let out_wide = Command::new(bin)
        .args([
            "--cd",
            repo_wide.to_str().unwrap(),
            "--nc",
            mock_wide.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "./count_eval.sh",
            "--min",
            "--unit",
            "cycles",
            "--workers",
            "12",
            "--leg-usd",
            "45",
            "--budget-usd",
            "180",
            "--legs",
            "13",
            "--no-referee",
            "--yes",
            "Minimize cycles",
        ])
        .output()
        .expect("run 12-worker v4 concurrency test");
    assert!(
        out_wide.status.success(),
        "wide12 failed:\nstderr:\n{}",
        String::from_utf8_lossy(&out_wide.stderr)
    );
    let st_wide = read_status_json(&repo_wide);
    assert_eq!(st_wide["incumbent_score"].as_f64(), Some(250.0));
    let wide_legs = st_wide["completed_legs"].as_array().unwrap();
    assert_eq!(wide_legs.len(), 13);
    // Leg 13 (Wave 2) inherited 250 and evaluated 250 unmodified -> must NOT get `improved_island: true`!
    let leg13 = wide_legs
        .iter()
        .find(|l| l["leg"].as_u64() == Some(13))
        .unwrap();
    assert_eq!(leg13["starting_score"].as_f64(), Some(250.0));
    assert_eq!(leg13["leg_best_score"].as_f64(), Some(250.0));
    assert_eq!(
        leg13["improved_island"].as_bool(),
        Some(false),
        "evaluating unmodified inherited 250 global seed must not falsely credit improved_island!"
    );
    // Verify the 11 untouched Wave-1 `work_dir`s did NOT trigger 11 redundant end-of-leg `count_eval.sh` runs:
    let eval_invocations = fs::read_to_string(&eval_count_file)
        .unwrap()
        .lines()
        .count();
    assert!(
        eval_invocations <= 7,
        "untouched work_dirs caused redundant evaluations: got {eval_invocations} eval runs!"
    );

    // 2. Referee threshold 80 & decision guard:
    //    Check #1: `(80, "CONTINUE")` -> must NOT reset because decision is CONTINUE!
    //    Check #2: `(78, "RESET")` -> must NOT reset because 78 < 80!
    //    Check #3: `(80, "RESET")` -> MUST reset because decision == RESET and 80 >= 80!
    let repo_ref = stage_sample_repo(&root.join("bar80"));
    let ref_seq_file = root.join("bar80.seq");
    let mock_ref = root.join("mock_bar80.py");
    fs::write(
        &mock_ref,
        format!(
            r#"#!/usr/bin/env python3
import json, os, pathlib, sys, time

args = sys.argv[1:]
os.chdir(args[args.index("-C") + 1])
prompt = sys.stdin.read()
seq_file = pathlib.Path({sf:?})

def emit(seq, kind, payload):
    print(json.dumps({{"protocol_version":1,"request_id":"r80","seq":seq,"type":kind,"payload":payload}}), flush=True)

emit(1, "input.accepted", {{"session_id":"s80","turn_id":"t1","item_id":"i1","kind":"prompt"}})
if "Recommend `\"decision\": \"RESET\"` ONLY when BOTH are clearly true" in prompt:
    idx = int(seq_file.read_text()) + 1 if seq_file.exists() else 1
    seq_file.write_text(str(idx))
    if idx == 1:
        reply = json.dumps({{"plateau_score": 80, "decision": "CONTINUE", "reason": "Score 80 but explicit CONTINUE."}})
    elif idx == 2:
        reply = json.dumps({{"plateau_score": 78, "decision": "RESET", "reason": "78 below 80 bar."}})
    else:
        reply = json.dumps({{"plateau_score": 80, "decision": "RESET", "reason": "Claude quantized 80 RESET plateau."}})
    emit(2, "assistant.message", {{"model_call_index": 1, "text": reply}})
    emit(3, "run.completed", {{"status": "completed", "cost_usd": 0.01}})
    sys.exit(0)

seq = 2
for step_i in range(8):
    emit(seq, "tool.call", {{"call_id": f"s_{{step_i}}", "tool": "Bash", "arguments": {{"command": "echo step"}}}})
    seq += 1
for call_idx, ctx in [(1, 60000), (2, 120000), (3, 180000)]:
    emit(seq, "tool.call", {{"call_id": f"m_{{call_idx}}", "tool": "Bash", "arguments": {{"command": "echo sweep"}}}})
    seq += 1
    emit(seq, "model.call.completed", {{"call_index": call_idx, "model": "claude-opus-5-5", "usage": {{"input_tokens": ctx, "output_tokens": 100, "cost": 0.5}}}})
    seq += 1
    time.sleep(0.15)
time.sleep(5.0)
"#,
            sf = ref_seq_file.to_string_lossy()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&mock_ref, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let out_ref = Command::new(bin)
        .args([
            "--cd",
            repo_ref.to_str().unwrap(),
            "--nc",
            mock_ref.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--legs",
            "1",
            "--referee-interval-secs",
            "0",
            "--leg-timeout",
            "20",
            "--yes",
            "Minimize cycles",
        ])
        .output()
        .expect("run bar80 referee test");
    assert!(out_ref.status.success());
    let st_ref = read_status_json(&repo_ref);
    let ref_legs = st_ref["completed_legs"].as_array().unwrap();
    assert_eq!(ref_legs[0]["stop_reason"].as_str(), Some("plateau_reset"));
    let checks = ref_legs[0]["referee_checks"].as_array().unwrap();
    assert_eq!(
        checks.len(),
        3,
        "Check 1 (80 CONTINUE) and Check 2 (78 RESET) must continue; Check 3 (80 RESET) must reset: {checks:?}"
    );

    // 3. Real-time shared pool budget ceiling (`LivePoolBudget`):
    //    4 concurrent workers each with `--leg-usd 45` and shared `--budget-usd 30`: when each worker
    //    streams `$10` (`4 * $10 = $40 >= $30`), `LivePoolBudget` halts active workers promptly at
    //    `budget_reached` rather than letting 4 workers burn `4 * $45 = $180`!
    let repo_cap = stage_sample_repo(&root.join("live-cap"));
    let mock_cap = root.join("mock_live_cap.py");
    fs::write(
        &mock_cap,
        r#"#!/usr/bin/env python3
import json, os, sys, time

args = sys.argv[1:]
os.chdir(args[args.index("-C") + 1])
_ = sys.stdin.read()

def emit(seq, kind, payload):
    print(json.dumps({"protocol_version":1,"request_id":"rlc","seq":seq,"type":kind,"payload":payload}), flush=True)

emit(1, "input.accepted", {"session_id":f"slc-{os.getpid()}","turn_id":"t1","item_id":"i1","kind":"prompt"})
for step_i in range(1, 10):
    emit(step_i + 1, "model.call.completed", {"call_index": step_i, "model": "claude-opus-5-5", "usage": {"input_tokens": 1000, "output_tokens": 100, "cost": 4.0}})
    time.sleep(0.08)
emit(20, "run.completed", {"status": "completed", "cost_usd": 36.0})
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&mock_cap, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let out_cap = Command::new(bin)
        .args([
            "--cd",
            repo_cap.to_str().unwrap(),
            "--nc",
            mock_cap.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--workers",
            "4",
            "--leg-usd",
            "45",
            "--budget-usd",
            "30",
            "--no-referee",
            "--yes",
            "Minimize cycles",
        ])
        .output()
        .expect("run live shared pool cap test");
    assert!(out_cap.status.success());
    let st_cap = read_status_json(&repo_cap);
    let total_spent: f64 = st_cap["total_spent_usd"].as_str().unwrap().parse().unwrap();
    assert!(
        (30.0..=48.0).contains(&total_spent),
        "live shared pool cap ($30) should halt 4x$36 workers near ~$32-$44 instead of $144, got ${total_spent}"
    );

    drop(remove_tree_force(&root));
}

#[test]
fn no_codesign_default_and_referee_gated_resume_across_premature_worker_halts() {
    let root = make_temp_dir("resume-and-codesign");
    let bin = env!("CARGO_BIN_EXE_nanoflush");

    // 1. Conflicting `--no-codesign` + `--codesign` must fail CLI validation cleanly:
    let repo_opt = stage_sample_repo(&root.join("codesign-opt"));
    let conflict = Command::new(bin)
        .args([
            "init",
            "--cd",
            repo_opt.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--codesign",
            "--no-codesign",
        ])
        .output()
        .expect("run conflicting codesign flags");
    assert!(!conflict.status.success());

    // 2. `--codesign` opt-in suppresses `--no-codesign`:
    let mock_codesign = root.join("mock_codesign_optin.py");
    fs::write(
        &mock_codesign,
        r#"#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
assert "--no-codesign" not in args, f"--codesign opt-in failed to suppress --no-codesign: {args}"
assert "--codesign" not in args, f"--codesign must not be forwarded literally to nanocode: {args}"
os.chdir(args[args.index("-C") + 1])
_ = sys.stdin.read()
print(json.dumps({"protocol_version":1,"request_id":"rcs","seq":1,"type":"input.accepted","payload":{"session_id":"scs"}}), flush=True)
print(json.dumps({"protocol_version":1,"request_id":"rcs","seq":2,"type":"run.completed","payload":{"status":"completed","cost_usd":0.10}}), flush=True)
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&mock_codesign, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out_cs = Command::new(bin)
        .args([
            "--cd",
            repo_opt.to_str().unwrap(),
            "--nc",
            mock_codesign.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--codesign",
            "--no-referee",
            "--legs",
            "1",
            "--yes",
            "Minimize cycles",
        ])
        .output()
        .expect("run --codesign opt-in test");
    assert!(
        out_cs.status.success(),
        "--codesign run failed:\n{}",
        String::from_utf8_lossy(&out_cs.stderr)
    );

    // 3. Multi-turn referee-gated `--resume` across premature worker exits + full cross-leg amnesia on reset:
    let repo_res = stage_sample_repo(&root.join("resume-e2e"));
    let mock_res = root.join("mock_resume_nc.py");
    fs::write(
        &mock_res,
        r##"#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys

args = sys.argv[1:]
assert "--no-codesign" in args, f"expected default --no-codesign in {args}"
resume_id = args[args.index("--resume") + 1] if "--resume" in args else None
ephemeral = "--ephemeral" in args
os.chdir(args[args.index("-C") + 1])
prompt = sys.stdin.read()

def emit(seq, kind, payload):
    print(json.dumps({"protocol_version":1,"request_id":"rres","seq":seq,"type":kind,"payload":payload}), flush=True)

if "numeric stretch goal" in prompt:
    assert ephemeral and resume_id is None
    emit(1, "input.accepted", {"session_id":"s-hint","turn_id":"t1","item_id":"i1","kind":"prompt"})
    emit(2, "assistant.message", {"model_call_index": 1, "text": '{"target": 75, "direction": "below", "hint": "go"}'})
    emit(3, "run.completed", {"status": "completed", "cost_usd": 0.01})
    sys.exit(0)

if "Recommend `\"decision\": \"RESET\"` ONLY when BOTH are clearly true" in prompt:
    assert ephemeral and resume_id is None
    # Verify turn-boundary referee sees cumulative steps across Turn 1 AND Turn 2+!
    assert "turn1_proto_step" in prompt, f"Turn 1 steps missing from cumulative referee prompt:\n{prompt}"
    assert "eval#1" in prompt and "400 [NEW BEST]" in prompt, f"Turn 1 eval missing:\n{prompt}"
    emit(1, "input.accepted", {"session_id":"s-ref","turn_id":"t1","item_id":"i1","kind":"prompt"})
    if "TURN3_SWEEP_PLATEAU" in prompt:
        reply = json.dumps({"plateau_score": 86, "decision": "RESET", "reason": "Exhausted local parameter tweaks at 92."})
    else:
        assert "turn2_arch_step" in prompt, f"Turn 2 steps missing from cumulative referee prompt:\n{prompt}"
        assert "140 [NEW BEST]" in prompt, f"Turn 2 eval missing:\n{prompt}"
        reply = json.dumps({"plateau_score": 22, "decision": "CONTINUE", "reason": "Just landed major architectural improvement to 140."})
    emit(2, "assistant.message", {"model_call_index": 1, "text": reply})
    emit(3, "run.completed", {"status": "completed", "cost_usd": 0.02})
    sys.exit(0)

# Worker execution:
assert not ephemeral, "Worker turn must not pass --ephemeral so --resume works inside isolated NANOCODE_HOME"
nc_home = pathlib.Path(os.environ["NANOCODE_HOME"])
tmp_dir = pathlib.Path(os.environ["TMPDIR"])
session_file = nc_home / "sim_session_state.json"
draft_tmp = tmp_dir / "draft_pass.py"
scratch_ws = pathlib.Path("scratch_notes.txt")
src = pathlib.Path("solver.py").read_text()

if "return 92" in src and resume_id is None:
    # Leg 2 after Leg 1's plateau_reset: verify 100% cross-leg amnesia across NANOCODE_HOME, TMPDIR, and workspace!
    assert not session_file.exists(), "NANOCODE_HOME session state leaked from Leg 1 into Leg 2!"
    assert not draft_tmp.exists(), "TMPDIR scratch file leaked from Leg 1 into Leg 2!"
    assert not scratch_ws.exists(), "Workspace scratch file leaked from Leg 1 into Leg 2!"
    pathlib.Path("solver.py").write_text("def answer():\n    return 42\n\ndef cycles():\n    return 78\n")
    subprocess.run(["nanoclimb-eval"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    emit(1, "input.accepted", {"session_id":"sess-astra-leg2","turn_id":"t1","item_id":"i1","kind":"prompt"})
    emit(2, "tool.call", {"call_id":"l2_1","tool":"Edit","arguments":{"file_path":"solver.py"}})
    emit(3, "model.call.completed", {"call_index":1,"model":"gpt-6.3-astra","usage":{"input_tokens":12000,"output_tokens":300,"cost":41.8}})
    emit(4, "run.completed", {"status":"completed","cost_usd":41.8})
    sys.exit(0)

if resume_id is None:
    # Leg 1, Turn 1: premature exit after 4 tool calls (< MIN_CALLS_BEFORE_REFEREE = 8) and $3 spend!
    assert not session_file.exists()
    session_file.write_text(json.dumps({"turn": 1}))
    draft_tmp.write_text("# in-leg tmp state\n")
    scratch_ws.write_text("turn 1 notes\n")
    pathlib.Path("solver.py").write_text("def answer():\n    return 42\n\ndef cycles():\n    return 400\n")
    subprocess.run(["nanoclimb-eval"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    emit(1, "input.accepted", {"session_id":"sess-astra-leg1","turn_id":"t1","item_id":"i1","kind":"prompt"})
    seq = 2
    for idx in range(4):
        emit(seq, "tool.call", {"call_id":f"t1_{idx}","tool":"Bash","arguments":{"command":f"python3 turn1_proto_step.py {idx}"}})
        seq += 1
    emit(seq, "model.call.completed", {"call_index":1,"model":"gpt-6.3-astra","usage":{"input_tokens":15000,"output_tokens":400,"cost":3.0}})
    emit(seq + 1, "run.completed", {"status":"completed","cost_usd":3.0})
    sys.exit(0)

assert resume_id == "sess-astra-leg1", f"expected --resume sess-astra-leg1, got {resume_id}"
assert "still active with budget remaining" in prompt, f"unexpected continuation prompt: {prompt}"
assert session_file.exists() and draft_tmp.exists() and scratch_ws.exists(), "in-leg state lost across --resume!"
state = json.loads(session_file.read_text())
turn_num = state["turn"] + 1
session_file.write_text(json.dumps({"turn": turn_num}))

emit(1, "input.accepted", {"session_id":"sess-astra-leg1","turn_id":f"t{turn_num}","item_id":"i1","kind":"prompt"})
if turn_num == 2:
    # Leg 1, Turn 2: 6 more tool calls (10 cumulative >= 8!), 20K tokens (< 25K 5% tick on 500K window so only turn-boundary referee fires!), improves 400 -> 140, halts early again!
    pathlib.Path("solver.py").write_text("def answer():\n    return 42\n\ndef cycles():\n    return 140\n")
    subprocess.run(["nanoclimb-eval"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    seq = 2
    for idx in range(6):
        emit(seq, "tool.call", {"call_id":f"t2_{idx}","tool":"Bash","arguments":{"command":f"python3 turn2_arch_step.py {idx}"}})
        seq += 1
    emit(seq, "model.call.completed", {"call_index":1,"model":"gpt-6.3-astra","usage":{"input_tokens":20000,"output_tokens":500,"cost":4.0}})
    emit(seq + 1, "run.completed", {"status":"completed","cost_usd":4.0})
    sys.exit(0)

# Leg 1, Turn 3: improves 140 -> 92, then sweeps 4 times and halts -> turn-boundary referee returns RESET (86 >= 80)!
pathlib.Path("solver.py").write_text("def answer():\n    return 42\n\ndef cycles():\n    return 92\n")
subprocess.run(["nanoclimb-eval"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
seq = 2
for idx in range(4):
    emit(seq, "tool.call", {"call_id":f"t3_{idx}","tool":"Bash","arguments":{"command":f"python3 sweep.py {idx} # TURN3_SWEEP_PLATEAU"}})
    seq += 1
emit(seq, "model.call.completed", {"call_index":1,"model":"gpt-6.3-astra","usage":{"input_tokens":24000,"output_tokens":400,"cost":5.0}})
emit(seq + 1, "run.completed", {"status":"completed","cost_usd":5.0})
"##,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&mock_res, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let out_res = Command::new(bin)
        .args([
            "--cd",
            repo_res.to_str().unwrap(),
            "--nc",
            mock_res.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--unit",
            "cycles",
            "--model",
            "gpt-6.3-astra",
            "--code-mode",
            "--leg-usd",
            "42",
            "--legs",
            "2",
            "--referee-interval-secs",
            "0",
            "--yes",
            "Minimize cycles in solver.py",
        ])
        .output()
        .expect("run referee-gated resume e2e test");
    assert!(
        out_res.status.success(),
        "resume e2e failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_res.stdout),
        String::from_utf8_lossy(&out_res.stderr)
    );

    let st = read_status_json(&repo_res);
    assert_eq!(st["incumbent_score"].as_f64(), Some(78.0));
    let legs = st["completed_legs"].as_array().unwrap();
    assert_eq!(legs.len(), 2);

    // Leg 1: 3 sub-turns via `--resume sess-astra-leg1`, 2 turn-boundary referee checks (step 10 CONTINUE, step 14 RESET),
    // cumulative spend = $3 + $4 + $5 + 2 * $0.02 = $12.04, score progressed 1000 -> 400 -> 140 -> 92!
    assert_eq!(legs[0]["turns"].as_u64(), Some(3));
    assert_eq!(legs[0]["leg_best_score"].as_f64(), Some(92.0));
    assert_eq!(legs[0]["stop_reason"].as_str(), Some("plateau_reset"));
    assert_eq!(legs[0]["spent_usd"].as_str(), Some("12.04"));
    let ref_checks = legs[0]["referee_checks"].as_array().unwrap();
    assert_eq!(ref_checks.len(), 2);
    assert_eq!(ref_checks[0]["tool_calls"].as_u64(), Some(10));
    assert_eq!(ref_checks[0]["decision"].as_str(), Some("CONTINUE"));
    assert_eq!(ref_checks[1]["tool_calls"].as_u64(), Some(14));
    assert_eq!(ref_checks[1]["decision"].as_str(), Some("RESET"));

    // Leg 2: inherited 92.0 with full cross-leg amnesia, reached 78.0 in 1 turn ($41.00 + $0.01 hint = $41.01, <= $0.99 left < min_continue):
    assert_eq!(legs[1]["starting_score"].as_f64(), Some(92.0));
    assert_eq!(legs[1]["leg_best_score"].as_f64(), Some(78.0));
    assert_eq!(legs[1]["turns"].as_u64(), Some(1));

    drop(remove_tree_force(&root));
}

fn write_executable(path: &Path, body: &str) {
    fs::write(path, body).expect("write executable script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod script");
    }
}

/// Mock `nanocode` for the `--kit` test: dumps each worker prompt plus what it can see of `kit/`
/// into `<dump_dir>/leg-<n>.json`, then improves `solver.py` by one fixed step per leg.
fn kit_audit_mock_script(dump_dir: &Path) -> String {
    format!(
        r#"#!/usr/bin/env python3
import json, os, re, stat, subprocess, sys

args = sys.argv[1:]
work_dir = args[args.index("-C") + 1]
os.chdir(work_dir)
prompt = sys.stdin.read()
dump_dir = {dump:?}

def emit(seq, kind, payload):
    print(json.dumps({{"protocol_version": 1, "request_id": "req-kit", "seq": seq, "type": kind, "payload": payload}}), flush=True)

emit(1, "input.accepted", {{"session_id": f"s-{{os.getpid()}}", "turn_id": "t1", "item_id": "i1", "kind": "prompt"}})

if "numeric stretch goal" in prompt:
    m = re.search(r"current solution \(([0-9.]+)", prompt)
    cur = float(m.group(1)) if m else 200.0
    emit(2, "assistant.message", {{"model_call_index": 1, "text": json.dumps({{"target": round(cur * 0.8), "direction": "below"}})}})
    emit(3, "run.completed", {{"status": "completed", "cost_usd": 0.01}})
    sys.exit(0)

seen = {{"prompt": prompt, "kit_exists": os.path.isdir("kit"), "files": {{}}, "dir_modes": {{}}, "write_blocked": None}}
if seen["kit_exists"]:
    for root, dirs, files in os.walk("kit"):
        seen["dir_modes"][root] = stat.S_IMODE(os.stat(root).st_mode)
        for name in files:
            full = os.path.join(root, name)
            seen["files"][full] = {{"mode": stat.S_IMODE(os.stat(full).st_mode), "text": open(full).read()}}
    try:
        open("kit/notes.md", "a").write("tampered\n")
        seen["write_blocked"] = False
    except OSError:
        seen["write_blocked"] = True

src = open("solver.py").read()
leg = 1 if "return 1000" in src else 2
json.dump(seen, open(os.path.join(dump_dir, f"leg-{{leg}}.json"), "w"))
new_score = 400 if leg == 1 else 300
open("solver.py", "w").write(f"def answer():\n    return 42\n\ndef cycles():\n    return {{new_score}}\n")
# Leg 1 uses upstream's shim name, leg 2 the fork alias: both must reach the same host evaluator.
subprocess.run(["nanoclimb-eval" if leg == 1 else "nanoflush-eval"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
emit(2, "model.call.completed", {{"call_index": 1, "model": "claude-opus-5-5", "usage": {{"input_tokens": 500, "output_tokens": 50, "cost": 0.25}}}})
emit(3, "run.completed", {{"status": "completed", "cost_usd": 0.25}})
"#,
        dump = dump_dir.to_string_lossy()
    )
}

const KIT_GUARD_EVAL: &str = "test ! -e kit && PYTHONPATH=. python3 tests/verify.py";

fn run_kit_audit(
    root: &Path,
    kit: Option<&Path>,
    eval_cmd: &str,
) -> (PathBuf, std::process::Output) {
    fs::create_dir_all(root).expect("create arm root");
    let repo = stage_sample_repo(root);
    let dump_dir = root.join("dump");
    fs::create_dir_all(&dump_dir).expect("create dump dir");
    let mock_nc = root.join("mock_kit_nc.py");
    write_executable(&mock_nc, &kit_audit_mock_script(&dump_dir));
    let mut args: Vec<String> = [
        "--cd",
        repo.to_str().unwrap(),
        "--nc",
        mock_nc.to_str().unwrap(),
        "--keep",
        "solver.py",
        "--eval",
        eval_cmd,
        "--min",
        "--unit",
        "cycles",
        "--legs",
        "2",
        "--no-referee",
        "--yes",
    ]
    .iter()
    .map(|&arg| arg.to_owned())
    .collect();
    if let Some(dir) = kit {
        args.push("--kit".to_owned());
        args.push(dir.to_string_lossy().into_owned());
    }
    args.push("Minimize cycles in solver.py".to_owned());
    let out = Command::new(env!("CARGO_BIN_EXE_nanoflush"))
        .args(&args)
        .output()
        .expect("run kit audit");
    (repo, out)
}

fn read_leg_dump(root: &Path, leg: u32) -> Value {
    let path = root.join("dump").join(format!("leg-{leg}.json"));
    serde_json::from_slice(&fs::read(&path).expect("read leg dump")).expect("parse leg dump")
}

#[test]
fn kit_flag_stages_readonly_kit_in_every_leg_and_default_prompt_is_unchanged() {
    let root = make_temp_dir("kit");
    let kit = root.join("my-kit");
    fs::create_dir_all(kit.join("refs")).unwrap();
    fs::create_dir_all(kit.join(".git")).unwrap();
    fs::write(kit.join(".git/HEAD"), "must not be copied\n").unwrap();
    fs::write(kit.join("notes.md"), "Dead end: lookup tables.\n").unwrap();
    fs::write(kit.join("refs/bound.txt"), "floor = 50\n").unwrap();

    // Arm A: upstream default (no --kit). Arm B: --kit. `KIT_GUARD_EVAL` makes the evaluator fail
    // if the kit ever reaches an evaluation tree.
    let arm_a = root.join("arm-default");
    let arm_b = root.join("arm-kit");
    let (repo_a, out_a) = run_kit_audit(&arm_a, None, KIT_GUARD_EVAL);
    let (repo_b, out_b) = run_kit_audit(&arm_b, Some(&kit), KIT_GUARD_EVAL);
    for out in [&out_a, &out_b] {
        assert!(
            out.status.success(),
            "kit audit run failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Both arms reach the same score: the kit never reaches an evaluation tree (the evaluator
    // would exit non-zero on `kit`), and it is not part of the harvested submission.
    for repo in [&repo_a, &repo_b] {
        let st = read_status_json(repo);
        assert_eq!(st["incumbent_score"].as_f64(), Some(300.0));
        assert!(!repo.join("kit").exists(), "kit leaked into the workspace");
        assert!(!repo.join(".nanoflush/best/kit").exists());
    }

    let mut kit_block = String::new();
    for leg in [1, 2] {
        let seen_a = read_leg_dump(&arm_a, leg);
        let seen_b = read_leg_dump(&arm_b, leg);
        let prompt_a = seen_a["prompt"].as_str().unwrap();
        let prompt_b = seen_b["prompt"].as_str().unwrap();

        // Default arm: no kit folder, and nothing about a kit in the prompt.
        assert_eq!(seen_a["kit_exists"].as_bool(), Some(false));
        assert!(!prompt_a.contains("kit"), "default prompt mentions a kit");
        assert!(prompt_a.ends_with("do not wrap up early after a modest improvement."));

        // Kit arm: the prompt is the default prompt plus one trailing kit paragraph.
        let extra = prompt_b
            .strip_prefix(prompt_a)
            .expect("kit prompt must extend the default prompt verbatim");
        assert!(
            extra.starts_with("\n\nKit: the read-only folder `kit/`"),
            "{extra}"
        );
        assert!(extra.contains("`kit/notes.md`") && extra.contains("`kit/refs/bound.txt`"));
        kit_block = extra.to_owned();

        // Every fresh leg sees the same read-only copy, minus excluded metadata such as `.git`.
        assert_eq!(seen_b["kit_exists"].as_bool(), Some(true), "leg {leg}");
        let files = seen_b["files"].as_object().unwrap();
        assert_eq!(files.len(), 2, "unexpected kit files: {files:?}");
        assert_eq!(
            files["kit/notes.md"]["text"].as_str(),
            Some("Dead end: lookup tables.\n"),
            "leg {leg} must not see an earlier leg's tampering"
        );
        assert_eq!(
            files["kit/refs/bound.txt"]["text"].as_str(),
            Some("floor = 50\n")
        );
        #[cfg(unix)]
        {
            for file in files.values() {
                assert_eq!(file["mode"].as_u64(), Some(0o444));
            }
            for (dir, mode) in seen_b["dir_modes"].as_object().unwrap() {
                assert_eq!(mode.as_u64(), Some(0o555), "{dir}");
            }
            assert_eq!(seen_b["write_blocked"].as_bool(), Some(true));
        }
    }
    assert!(!kit_block.is_empty());
    assert_eq!(
        fs::read_to_string(kit.join("notes.md")).unwrap(),
        "Dead end: lookup tables.\n"
    );

    // The ledger records the kit only when it was used.
    let hist_a = fs::read_to_string(repo_a.join(".nanoflush/history.jsonl")).unwrap();
    let hist_b = fs::read_to_string(repo_b.join(".nanoflush/history.jsonl")).unwrap();
    assert!(!hist_a.contains("kit_files"));
    assert_eq!(hist_b.matches("\"kit_files\":2").count(), 2);

    // Guards: a missing kit directory, and a repository that already has a top-level `kit`.
    let (_, missing) = run_kit_audit(
        &root.join("arm-missing"),
        Some(&root.join("no-such-kit")),
        KIT_GUARD_EVAL,
    );
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("--kit"));

    let clash_root = root.join("arm-clash");
    fs::create_dir_all(clash_root.join("repo/kit")).unwrap();
    fs::write(clash_root.join("repo/kit/own.txt"), "repo file\n").unwrap();
    let (_, clash) = run_kit_audit(
        &clash_root,
        Some(&kit),
        "PYTHONPATH=. python3 tests/verify.py",
    );
    assert!(!clash.status.success());
    assert!(
        String::from_utf8_lossy(&clash.stderr).contains("already has a top-level `kit` entry"),
        "{}",
        String::from_utf8_lossy(&clash.stderr)
    );

    drop(remove_tree_force(&root));
}

/// Mock `nanocode` that rewrites `solver.py` to report `new_cycles` and evaluates it once.
fn fixed_step_mock_script(new_cycles: u32) -> String {
    format!(
        r#"#!/usr/bin/env python3
import json, os, re, subprocess, sys

args = sys.argv[1:]
os.chdir(args[args.index("-C") + 1])
prompt = sys.stdin.read()

def emit(seq, kind, payload):
    print(json.dumps({{"protocol_version": 1, "request_id": "req-gate", "seq": seq, "type": kind, "payload": payload}}), flush=True)

emit(1, "input.accepted", {{"session_id": f"s-{{os.getpid()}}", "turn_id": "t1", "item_id": "i1", "kind": "prompt"}})
if "numeric stretch goal" in prompt:
    m = re.search(r"current solution \(([0-9.]+)", prompt)
    cur = float(m.group(1)) if m else 200.0
    emit(2, "assistant.message", {{"model_call_index": 1, "text": json.dumps({{"target": round(cur * 0.8), "direction": "below"}})}})
    emit(3, "run.completed", {{"status": "completed", "cost_usd": 0.01}})
    sys.exit(0)
open("solver.py", "w").write("def answer():\n    return 42\n\ndef cycles():\n    return {new_cycles}\n")
subprocess.run(["nanoclimb-eval"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
emit(2, "model.call.completed", {{"call_index": 1, "model": "claude-opus-5-5", "usage": {{"input_tokens": 500, "output_tokens": 50, "cost": 0.25}}}})
emit(3, "run.completed", {{"status": "completed", "cost_usd": 0.25}})
"#
    )
}

fn run_fixed_step_arm(
    root: &Path,
    new_cycles: u32,
    extra: &[&str],
) -> (PathBuf, std::process::Output) {
    run_fixed_step_arm_legs(root, new_cycles, "1", extra)
}

fn run_fixed_step_arm_legs(
    root: &Path,
    new_cycles: u32,
    legs: &str,
    extra: &[&str],
) -> (PathBuf, std::process::Output) {
    fs::create_dir_all(root).expect("create arm root");
    let repo = stage_sample_repo(root);
    let mock_nc = root.join("mock_gate_nc.py");
    write_executable(&mock_nc, &fixed_step_mock_script(new_cycles));
    let mut args = vec![
        "--cd",
        repo.to_str().unwrap(),
        "--nc",
        mock_nc.to_str().unwrap(),
        "--keep",
        "solver.py",
        "--eval",
        "PYTHONPATH=. python3 tests/verify.py",
        "--min",
        "--unit",
        "cycles",
        "--legs",
        legs,
        "--no-referee",
        "--yes",
    ];
    args.extend_from_slice(extra);
    args.push("Minimize cycles in solver.py");
    let out = Command::new(env!("CARGO_BIN_EXE_nanoflush"))
        .args(&args)
        .output()
        .expect("run fixed-step arm");
    (repo, out)
}

/// Splits `.nanoflush/history.jsonl` into paired-gate events and completed-leg records.
fn read_history(repo: &Path) -> (Vec<Value>, Vec<Value>) {
    let text = fs::read_to_string(repo.join(".nanoflush/history.jsonl")).expect("read history");
    let lines: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("history line is json"))
        .collect();
    lines
        .into_iter()
        .filter(|line| line.get("event").is_none() || line["event"] == "paired_gate")
        .partition(|line| line["event"].as_str() == Some("paired_gate"))
}

fn read_rules_events(repo: &Path) -> Vec<Value> {
    read_json_lines(&repo.join(".nanoflush/history.jsonl"))
        .into_iter()
        .filter(|line| line["event"].as_str() == Some("rules_check"))
        .collect()
}

fn assert_run_ok(out: &std::process::Output) {
    assert!(
        out.status.success(),
        "run failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn paired_gate_promotes_real_gain_rejects_gain_below_bar_and_is_off_by_default() {
    let root = make_temp_dir("paired-gate");
    let gate = ["--paired-reads", "3", "--promote-bar", "5"];

    // Arm 1: a real 60% gain clears a 5% bar on all three back-to-back reads.
    let (repo, out) = run_fixed_step_arm(&root.join("pass"), 400, &gate);
    assert_run_ok(&out);
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(400.0)
    );
    assert!(
        fs::read_to_string(repo.join("solver.py"))
            .unwrap()
            .contains("return 400")
    );
    let (events, legs) = read_history(&repo);
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event["stage"].as_str(), Some("leg_end"));
    assert_eq!(event["parent"].as_str(), Some("global"));
    assert_eq!(event["leg"].as_u64(), Some(1));
    assert_eq!(event["reads_requested"].as_u64(), Some(3));
    assert_eq!(event["bar_pct"].as_f64(), Some(5.0));
    assert_eq!(event["parent_recorded_score"].as_f64(), Some(1_000.0));
    assert_eq!(event["candidate_screen_score"].as_f64(), Some(400.0));
    let pairs = event["pairs"].as_array().unwrap();
    assert_eq!(pairs.len(), 3, "every pair is recorded in the ledger");
    for pair in pairs {
        assert_eq!(pair["parent"].as_f64(), Some(1_000.0));
        assert_eq!(pair["candidate"].as_f64(), Some(400.0));
        assert_eq!(pair["gain_pct"].as_f64(), Some(60.0));
    }
    assert_eq!(event["mean_gain_pct"].as_f64(), Some(60.0));
    assert_eq!(event["passed"].as_bool(), Some(true));
    assert_eq!(legs.len(), 1);
    assert_eq!(legs[0]["improved_incumbent"].as_bool(), Some(true));
    assert!(legs[0].get("gate_rejected").is_none());
    assert!(String::from_utf8_lossy(&out.stderr).contains("-> PROMOTE"));

    // Arm 2: a 1% gain passes the upstream single-eval screen but not the 5% bar.
    let (repo, out) = run_fixed_step_arm(&root.join("reject"), 990, &gate);
    assert_run_ok(&out);
    let status = read_status_json(&repo);
    assert_eq!(status["incumbent_score"].as_f64(), Some(1_000.0));
    assert!(status["incumbent_leg"].is_null());
    for kept in ["solver.py", ".nanoflush/best/solver.py"] {
        assert!(
            fs::read_to_string(repo.join(kept))
                .unwrap()
                .contains("return 1000"),
            "{kept} must keep the parent"
        );
    }
    let (events, legs) = read_history(&repo);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["pairs"].as_array().unwrap().len(), 3);
    assert_eq!(events[0]["mean_gain_pct"].as_f64(), Some(1.0));
    assert_eq!(events[0]["passed"].as_bool(), Some(false));
    assert_eq!(legs[0]["leg_best_score"].as_f64(), Some(990.0));
    assert_eq!(legs[0]["improved_incumbent"].as_bool(), Some(false));
    assert_eq!(legs[0]["improved_island"].as_bool(), Some(false));
    assert_eq!(legs[0]["gate_rejected"].as_bool(), Some(true));
    assert_eq!(status["islands"][0]["consecutive_stalls"].as_u64(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("REJECTED by paired gate"));

    // Arm 3: the same 1% step with no fork flags is promoted exactly as upstream does, and the
    // ledger carries no gate data at all.
    let (repo, out) = run_fixed_step_arm(&root.join("default"), 990, &[]);
    assert_run_ok(&out);
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(990.0)
    );
    let raw = fs::read_to_string(repo.join(".nanoflush/history.jsonl")).unwrap();
    assert!(!raw.contains("paired_gate") && !raw.contains("gate_rejected"));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("paired gate"));

    // Arm 4: isolated mode gates the island best; the global best is the same file, so the one
    // verdict covers both replacements. With no --promote-bar any positive mean gain passes.
    let (repo, out) = run_fixed_step_arm(
        &root.join("isolated"),
        990,
        &["--swarm-mode", "isolated", "--paired-reads", "2"],
    );
    assert_run_ok(&out);
    let status = read_status_json(&repo);
    assert_eq!(status["incumbent_score"].as_f64(), Some(990.0));
    assert_eq!(status["islands"][0]["best_score"].as_f64(), Some(990.0));
    let (events, _) = read_history(&repo);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["parent"].as_str(), Some("island"));
    assert_eq!(events[0]["bar_pct"].as_f64(), Some(0.0));
    assert_eq!(events[0]["passed"].as_bool(), Some(true));
    assert!(
        fs::read_to_string(repo.join(".nanoflush/islands/island-01/best/solver.py"))
            .unwrap()
            .contains("return 990")
    );

    // Flag validation.
    for (bad, needle) in [
        (
            &["--promote-bar", "2"][..],
            "--promote-bar requires --paired-reads",
        ),
        (
            &["--paired-reads", "0"][..],
            "--paired-reads must be at least 1",
        ),
        (
            &["--paired-reads", "2", "--promote-bar", "-1"][..],
            "non-negative percentage",
        ),
    ] {
        let (_, out) = run_fixed_step_arm(&root.join("bad"), 400, bad);
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(needle),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        drop(remove_tree_force(&root.join("bad")));
    }

    drop(remove_tree_force(&root));
}

#[test]
fn paired_gate_also_guards_live_inflight_seed_promotion() {
    let root = make_temp_dir("paired-gate-inflight");
    let repo = stage_sample_repo(&root);
    let mock_nc = root.join("mock_live_promo.py");
    let flag_path = root.join("slot0_checkpointed.flag");
    // Slot 0 stays busy long enough for slot 1 to finish, pass its own gate, and then gate
    // slot 0's in-flight checkpoint before seeding leg 3 from it.
    write_executable(&mock_nc, &live_promo_mock_script(&flag_path, 6.0));

    let out = Command::new(env!("CARGO_BIN_EXE_nanoflush"))
        .args([
            "--cd",
            repo.to_str().unwrap(),
            "--nc",
            mock_nc.to_str().unwrap(),
            "--keep",
            "solver.py",
            "--eval",
            "PYTHONPATH=. python3 tests/verify.py",
            "--min",
            "--unit",
            "cycles",
            "--workers",
            "2",
            "--no-referee",
            "--legs",
            "3",
            "--paired-reads",
            "2",
            "--promote-bar",
            "1",
            "--yes",
            "Minimize cycles in solver.py",
        ])
        .output()
        .expect("run gated live promotion test");
    assert_run_ok(&out);

    let st = read_status_json(&repo);
    assert_eq!(st["incumbent_score"].as_f64(), Some(85.0));
    let legs = st["completed_legs"].as_array().unwrap();
    let leg3 = legs.iter().find(|l| l["leg"].as_u64() == Some(3)).unwrap();
    assert_eq!(leg3["starting_score"].as_f64(), Some(120.0));

    let (events, _) = read_history(&repo);
    let inflight: Vec<&Value> = events
        .iter()
        .filter(|event| event["stage"].as_str() == Some("inflight"))
        .collect();
    assert_eq!(inflight.len(), 1, "events: {events:?}");
    // Slot 1's 500 was promoted first, so the in-flight 120 is read against a snapshot of 500.
    // (Slot 0 owns island 1; which leg number it drew depends on thread start order.)
    assert_eq!(inflight[0]["island"].as_u64(), Some(1));
    assert_eq!(inflight[0]["parent"].as_str(), Some("global"));
    for pair in inflight[0]["pairs"].as_array().unwrap() {
        assert_eq!(pair["parent"].as_f64(), Some(500.0));
        assert_eq!(pair["candidate"].as_f64(), Some(120.0));
    }
    assert_eq!(inflight[0]["mean_gain_pct"].as_f64(), Some(76.0));
    assert_eq!(inflight[0]["passed"].as_bool(), Some(true));
    // Every promotion in this run went through the gate, two pairs each.
    assert!(events.len() >= 3);
    for event in &events {
        assert_eq!(event["pairs"].as_array().unwrap().len(), 2);
        assert_eq!(event["passed"].as_bool(), Some(true));
    }

    drop(remove_tree_force(&root));
}

/// Runs one leg of the mock worker in `tests/fixtures/mock_noisy_toy_nanocode.py` against a copy
/// of `examples/toy-schedule-noisy`, replaying the evaluator's jitter from `NOISY_TOY_SEED`.
fn run_noisy_toy_arm(
    root: &Path,
    worker_mode: &str,
    extra: &[&str],
) -> (PathBuf, std::process::Output) {
    let repo = root.join("repo");
    fs::create_dir_all(&repo).expect("create noisy toy repo");
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/toy-schedule-noisy");
    for name in ["schedule.py", "eval.py"] {
        fs::copy(example.join(name), repo.join(name)).expect("copy noisy toy example file");
    }
    let mock_nc = root.join("mock_noisy_toy_nanocode.py");
    write_executable(
        &mock_nc,
        include_str!("fixtures/mock_noisy_toy_nanocode.py"),
    );
    let eval_cmd = format!(
        "NANOFLUSH_NOISE_SEED={NOISY_TOY_SEED} NANOFLUSH_NOISE_COUNTER='{}' python3 eval.py",
        root.join("noise.counter").display()
    );
    let mut args = vec![
        "--cd",
        repo.to_str().unwrap(),
        "--nc",
        mock_nc.to_str().unwrap(),
        "--keep",
        "schedule.py",
        "--eval",
        eval_cmd.as_str(),
        "--min",
        "--unit",
        "cycles",
        "--legs",
        "1",
        "--no-referee",
        "--yes",
    ];
    args.extend_from_slice(extra);
    args.push("Minimize VLIW clock cycles for n=64 in schedule.py");
    let out = Command::new(env!("CARGO_BIN_EXE_nanoflush"))
        .env("NANOFLUSH_TEST_WORKER_MODE", worker_mode)
        .args(&args)
        .output()
        .expect("run noisy toy arm");
    (repo, out)
}

/// Jitter seed for the noisy toy test. The evaluator replays one draw per call, so the outcome
/// is deterministic for a fixed order of evaluations (1 baseline, 6 worker reads, 1 harvest
/// verification, then the paired reads). With this seed the baseline read is `448.985` and the
/// harvest read is `428.575` for a file whose true score is still `448`. If a change adds or
/// removes an evaluation before the gate, pick a seed again (any seed where the default arm
/// promotes) rather than loosening the assertions.
const NOISY_TOY_SEED: u32 = 9;
const NOISY_TOY_TRUE_BASELINE: f64 = 448.0;

#[test]
fn noisy_evaluator_fools_single_eval_greedy_but_not_the_paired_gate() {
    let root = make_temp_dir("noisy-toy");
    let gate = ["--paired-reads", "6", "--promote-bar", "1"];
    let comment_only = |repo: &Path, rel: &str| {
        let text = fs::read_to_string(repo.join(rel)).unwrap();
        let original = include_str!("../examples/toy-schedule-noisy/schedule.py");
        text.strip_prefix(original)
            .is_some_and(|tail| tail.trim() == "# retuned (no functional change)")
    };

    // Arm A (upstream default): a comment-only edit is promoted on one lucky read.
    let (repo, out) = run_noisy_toy_arm(&root.join("greedy"), "noop", &[]);
    assert_run_ok(&out);
    let status = read_status_json(&repo);
    let baseline = status["baseline_score"].as_f64().unwrap();
    let promoted = status["incumbent_score"].as_f64().unwrap();
    assert!(
        (baseline - NOISY_TOY_TRUE_BASELINE).abs() < NOISY_TOY_TRUE_BASELINE * 0.1,
        "baseline read {baseline} should be the true 448 plus jitter"
    );
    assert!(
        promoted < baseline * 0.97,
        "single-eval greedy should record a >3% 'gain' ({baseline} -> {promoted}); see NOISY_TOY_SEED"
    );
    assert_eq!(status["incumbent_leg"].as_u64(), Some(1));
    assert_eq!(
        status["completed_legs"][0]["improved_incumbent"].as_bool(),
        Some(true)
    );
    // ...yet the promoted file is the starter schedule plus a comment: true score unchanged.
    assert!(comment_only(&repo, ".nanoflush/best/schedule.py"));
    assert!(comment_only(&repo, "schedule.py"));
    let (events, _) = read_history(&repo);
    assert!(events.is_empty());

    // Arm B (paired gate): identical jitter sequence up to the gate, so the same lucky read
    // passes the single-eval screen, but six back-to-back pairs show no gain and it is refused.
    let (repo, out) = run_noisy_toy_arm(&root.join("gated"), "noop", &gate);
    assert_run_ok(&out);
    let status = read_status_json(&repo);
    assert_eq!(status["baseline_score"].as_f64(), Some(baseline));
    assert_eq!(status["incumbent_score"].as_f64(), Some(baseline));
    assert!(status["incumbent_leg"].is_null());
    let leg = &status["completed_legs"][0];
    assert_eq!(leg["leg_best_score"].as_f64(), Some(promoted));
    assert_eq!(leg["improved_incumbent"].as_bool(), Some(false));
    assert_eq!(leg["gate_rejected"].as_bool(), Some(true));
    assert!(!comment_only(&repo, ".nanoflush/best/schedule.py"));
    assert_eq!(
        fs::read_to_string(repo.join("schedule.py")).unwrap(),
        include_str!("../examples/toy-schedule-noisy/schedule.py"),
        "the workspace keeps the parent"
    );
    let (events, _) = read_history(&repo);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["candidate_screen_score"].as_f64(), Some(promoted));
    let pairs = events[0]["pairs"].as_array().unwrap();
    assert_eq!(pairs.len(), 6);
    for pair in pairs {
        // Both sides of every pair are the same true 448 seen through different jitter.
        for side in ["parent", "candidate"] {
            let read = pair[side].as_f64().unwrap();
            assert!((read - NOISY_TOY_TRUE_BASELINE).abs() < NOISY_TOY_TRUE_BASELINE * 0.1);
        }
    }
    let mean = events[0]["mean_gain_pct"].as_f64().unwrap();
    assert!(
        mean < 1.0,
        "mean paired gain {mean}% must stay under the 1% bar"
    );
    assert_eq!(events[0]["passed"].as_bool(), Some(false));

    // Arm C: the gate is not simply refusing everything. A really shorter schedule (320 true
    // cycles) clears it under the same noise.
    let (repo, out) = run_noisy_toy_arm(&root.join("real"), "real", &gate);
    assert_run_ok(&out);
    let status = read_status_json(&repo);
    let improved = status["incumbent_score"].as_f64().unwrap();
    assert!(
        (improved - 320.0).abs() < 32.0,
        "expected about 320, got {improved}"
    );
    let (events, _) = read_history(&repo);
    assert_eq!(events.len(), 1);
    assert!(events[0]["mean_gain_pct"].as_f64().unwrap() > 20.0);
    assert_eq!(events[0]["passed"].as_bool(), Some(true));
    // The score recorded for the new incumbent is the mean of its six paired reads, not the one
    // read that got it past the screen.
    let reads: Vec<f64> = events[0]["pairs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| pair["candidate"].as_f64().unwrap())
        .collect();
    let paired_mean = reads.iter().sum::<f64>() / 6.0;
    assert!((improved - paired_mean).abs() < 1e-9);
    let leg = &status["completed_legs"][0];
    assert_eq!(leg["incumbent_after"].as_f64(), Some(improved));
    assert_ne!(
        leg["leg_best_score"].as_f64(),
        Some(improved),
        "the single screen read stays in the leg record as leg_best_score"
    );
    assert!(
        fs::read_to_string(repo.join("schedule.py"))
            .unwrap()
            .contains("('MUL', 0, 0, 51)")
    );

    drop(remove_tree_force(&root));
}

#[test]
fn no_hint_flag_keeps_every_leg_unhinted() {
    let root = make_temp_dir("no-hint");

    // Upstream default: leg 1 is unhinted, leg 2 gets a numeric stretch target from a model call.
    let (repo, out) = run_fixed_step_arm_legs(&root.join("default"), 400, "2", &[]);
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    assert_eq!(legs.len(), 2);
    assert!(legs[0]["target_hint"].is_null());
    assert_eq!(legs[1]["target_hint"].as_f64(), Some(320.0));
    assert_eq!(legs[1]["hint_tier"].as_str(), Some("medium"));
    let default_spend = read_status_json(&repo)["total_spent_usd"].clone();

    // --no-hint: no leg gets a target, and the hint call (1 cent in the mock) is never made.
    let (repo, out) = run_fixed_step_arm_legs(&root.join("no-hint"), 400, "2", &["--no-hint"]);
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    assert_eq!(legs.len(), 2);
    for leg in &legs {
        assert!(leg["target_hint"].is_null() && leg["hint_tier"].is_null());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(stderr.matches("· unhinted").count(), 2, "{stderr}");
    assert_ne!(read_status_json(&repo)["total_spent_usd"], default_spend);

    let (_, out) = run_fixed_step_arm(&root.join("bad"), 400, &["--no-hint", "--hint-first-leg"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--no-hint and --hint-first-leg"));

    drop(remove_tree_force(&root));
}

/// Runs the mock worker in `tests/fixtures/mock_budget_nanocode.py` on the sample repo. Returns
/// the repo, the directory the mock dumps its observations into, and the process output.
fn run_budget_arm(
    root: &Path,
    worker_mode: &str,
    eval_cmd: &str,
    extra: &[&str],
) -> (PathBuf, PathBuf, std::process::Output) {
    fs::create_dir_all(root).expect("create arm root");
    let repo = stage_sample_repo(root);
    let dump = root.join("dump");
    fs::create_dir_all(&dump).expect("create dump dir");
    let mock_nc = root.join("mock_budget_nanocode.py");
    write_executable(&mock_nc, include_str!("fixtures/mock_budget_nanocode.py"));
    let mut args = vec![
        "--cd",
        repo.to_str().unwrap(),
        "--nc",
        mock_nc.to_str().unwrap(),
        "--keep",
        "solver.py",
        "--eval",
        eval_cmd,
        "--min",
        "--unit",
        "cycles",
        "--yes",
    ];
    args.extend_from_slice(extra);
    args.push("Minimize cycles in solver.py");
    let out = Command::new(env!("CARGO_BIN_EXE_nanoflush"))
        .env("NANOFLUSH_TEST_WORKER_MODE", worker_mode)
        .env("NANOFLUSH_TEST_DUMP", &dump)
        .args(&args)
        .output()
        .expect("run budget arm");
    (repo, dump, out)
}

fn read_json_lines(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).expect("json line"))
        .collect()
}

const SAMPLE_EVAL: &str = "PYTHONPATH=. python3 tests/verify.py";

#[test]
fn fixed_leg_budgets_end_legs_on_evals_or_minutes_and_resume_early_wrap_ups() {
    let root = make_temp_dir("leg-budget");

    // Arm A (upstream, --no-referee): the leg is over when the worker first stops talking.
    let (repo, dump, out) = run_budget_arm(
        &root.join("default"),
        "step",
        SAMPLE_EVAL,
        &["--legs", "1", "--no-referee"],
    );
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    assert_eq!(legs[0]["stop_reason"].as_str(), Some("completed"));
    assert_eq!(legs[0]["turns"].as_u64(), Some(1));
    assert_eq!(legs[0]["leg_best_score"].as_f64(), Some(950.0));
    assert!(legs[0].get("worker_evals").is_none());
    let default_prompt = fs::read_to_string(dump.join("prompt-0.txt")).unwrap();
    assert!(!default_prompt.contains("Budget:"));

    // Arm B (--evals-per-leg 3): the same worker wraps up after one evaluation each turn and is
    // resumed until the third evaluation, which ends the leg.
    let (repo, dump, out) = run_budget_arm(
        &root.join("evals-step"),
        "step",
        SAMPLE_EVAL,
        &["--legs", "1", "--evals-per-leg", "3"],
    );
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    assert_eq!(legs[0]["stop_reason"].as_str(), Some("eval_budget_reached"));
    assert_eq!(legs[0]["turns"].as_u64(), Some(3));
    assert_eq!(legs[0]["worker_evals"].as_u64(), Some(3));
    assert_eq!(legs[0]["leg_best_score"].as_f64(), Some(850.0));
    assert!(
        legs[0]["referee_checks"].is_null(),
        "a fixed budget replaces the referee"
    );
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(850.0)
    );
    let turns = read_json_lines(&dump.join("turns.log"));
    let resumed: Vec<bool> = turns
        .iter()
        .map(|t| t["resumed"].as_bool().unwrap())
        .collect();
    assert_eq!(resumed, [false, true, true]);
    let prompt = fs::read_to_string(dump.join("prompt-0.txt")).unwrap();
    assert_eq!(
        prompt.strip_prefix(default_prompt.as_str()),
        Some(
            "\n\nBudget: this session ends after 3 evaluations. Every `nanoclimb-eval` call \
             counts, valid or not, so decide what each one is for. Your starting score is \
             already verified: do not spend an evaluation re-measuring it."
        ),
        "the budget prompt is the default prompt plus one paragraph"
    );

    // Arm C (--evals-per-leg 3, a worker that would evaluate eight times in one turn): exactly
    // three evaluations run; anything after that is refused and the worker is stopped.
    let (repo, dump, out) = run_budget_arm(
        &root.join("evals-greedy"),
        "greedy",
        SAMPLE_EVAL,
        &["--legs", "1", "--evals-per-leg", "3"],
    );
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    assert_eq!(legs[0]["stop_reason"].as_str(), Some("eval_budget_reached"));
    assert_eq!(legs[0]["turns"].as_u64(), Some(1));
    assert_eq!(legs[0]["worker_evals"].as_u64(), Some(3));
    assert_eq!(legs[0]["leg_best_score"].as_f64(), Some(850.0));
    let attempts = read_json_lines(&dump.join("evals.log"));
    assert!(attempts.len() >= 3 && attempts.len() < 8, "{attempts:?}");
    for (idx, attempt) in attempts.iter().enumerate() {
        if idx < 3 {
            assert_eq!(attempt["rc"].as_i64(), Some(0), "{attempt}");
        } else {
            assert_ne!(attempt["rc"].as_i64(), Some(0), "{attempt}");
            assert!(
                attempt["stderr"]
                    .as_str()
                    .unwrap()
                    .contains("evaluation budget is used up (3 of 3)"),
                "{attempt}"
            );
        }
    }
    let pool_evals = read_json_lines(&repo.join(".nanoflush/eval_events.jsonl"));
    assert_eq!(pool_evals.len(), 3);

    // Arm D (--leg-minutes): a worker that goes idle is stopped at the time budget and its
    // evaluated candidate is still harvested.
    let started = std::time::Instant::now();
    let (repo, dump, out) = run_budget_arm(
        &root.join("minutes"),
        "sleep",
        SAMPLE_EVAL,
        &["--legs", "1", "--leg-minutes", "0.05"],
    );
    assert_run_ok(&out);
    assert!(
        started.elapsed().as_secs() < 30,
        "leg must end at 3 s, not at the mock's 60 s"
    );
    let (_, legs) = read_history(&repo);
    assert_eq!(legs[0]["stop_reason"].as_str(), Some("time_budget_reached"));
    assert_eq!(legs[0]["worker_evals"].as_u64(), Some(1));
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(950.0)
    );
    assert!(
        fs::read_to_string(dump.join("prompt-0.txt"))
            .unwrap()
            .ends_with("\n\nBudget: this session ends after 0.05 minutes.")
    );

    // Flag validation.
    for (bad, needle) in [
        (
            &["--evals-per-leg", "0"][..],
            "--evals-per-leg must be at least 1",
        ),
        (&["--leg-minutes", "0"][..], "positive number of minutes"),
        (
            &["--leg-minutes", "5", "--leg-timeout", "60"][..],
            "cannot set both --leg-minutes and --leg-timeout",
        ),
    ] {
        let (_, _, out) = run_budget_arm(&root.join("bad"), "step", SAMPLE_EVAL, bad);
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(needle),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        drop(remove_tree_force(&root.join("bad")));
    }

    drop(remove_tree_force(&root));
}

#[test]
fn eval_budget_caps_all_evaluations_of_a_run_and_reserves_host_reads() {
    let root = make_temp_dir("eval-budget");

    // No budget: evaluations are still counted, and all five legs run (1 worker read + 1
    // verification read each).
    let (repo, _, out) = run_budget_arm(
        &root.join("uncapped"),
        "step",
        SAMPLE_EVAL,
        &["--legs", "5", "--no-referee", "--no-hint"],
    );
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    assert_eq!(legs.len(), 5);
    assert!(legs[0].get("worker_evals").is_none());
    assert_eq!(read_status_json(&repo)["evals_used"].as_u64(), Some(10));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("evaluation budget"));

    // --eval-budget 6: the same run stops launching legs after three.
    let (repo, _, out) = run_budget_arm(
        &root.join("capped"),
        "step",
        SAMPLE_EVAL,
        &[
            "--legs",
            "5",
            "--no-referee",
            "--no-hint",
            "--eval-budget",
            "6",
        ],
    );
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    assert_eq!(legs.len(), 3);
    let status = read_status_json(&repo);
    assert_eq!(status["evals_used"].as_u64(), Some(6));
    assert_eq!(status["incumbent_score"].as_f64(), Some(850.0));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("evaluation budget · 6 of 6 used"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // --eval-budget 4, a worker that wants eight evaluations: it gets three, because the
    // fourth is held back for verifying its result; the leg then ends and is still promoted.
    let (repo, dump, out) = run_budget_arm(
        &root.join("greedy"),
        "greedy",
        SAMPLE_EVAL,
        &["--legs", "1", "--no-referee", "--eval-budget", "4"],
    );
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    assert_eq!(
        legs[0]["stop_reason"].as_str(),
        Some("run_eval_budget_reached")
    );
    assert_eq!(legs[0]["worker_evals"].as_u64(), Some(3));
    let status = read_status_json(&repo);
    assert_eq!(status["evals_used"].as_u64(), Some(4));
    assert_eq!(status["incumbent_score"].as_f64(), Some(850.0));
    let attempts = read_json_lines(&dump.join("evals.log"));
    assert!(attempts.len() > 3, "{attempts:?}");
    assert!(
        attempts[3]["stderr"]
            .as_str()
            .unwrap()
            .contains("run's evaluation budget is used up"),
        "{attempts:?}"
    );

    // With the paired gate a leg reserves 1 + 2K host reads. Budget 9, K = 2: the first leg
    // uses 6 (1 worker, 1 verification, 4 gate reads); a second leg would need 5 reserved plus
    // one for its worker, which does not fit, so it is never launched.
    let (repo, _, out) = run_budget_arm(
        &root.join("gated"),
        "step",
        SAMPLE_EVAL,
        &[
            "--legs",
            "3",
            "--no-referee",
            "--no-hint",
            "--paired-reads",
            "2",
            "--eval-budget",
            "9",
        ],
    );
    assert_run_ok(&out);
    let (gates, legs) = read_history(&repo);
    assert_eq!(legs.len(), 1);
    assert_eq!(gates.len(), 1);
    assert_eq!(gates[0]["passed"].as_bool(), Some(true));
    let status = read_status_json(&repo);
    assert_eq!(status["evals_used"].as_u64(), Some(6));
    assert_eq!(status["incumbent_score"].as_f64(), Some(950.0));

    let (_, _, out) = run_budget_arm(
        &root.join("bad"),
        "step",
        SAMPLE_EVAL,
        &["--eval-budget", "0"],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--eval-budget must be at least 1"));

    drop(remove_tree_force(&root));
}

/// Runs the scripted mock worker in `tests/fixtures/mock_swarm_nanocode.py` on the sample repo.
/// `script` is the JSON leg script; `verifier` is the mock verifier's reply mode.
fn run_swarm_arm(
    root: &Path,
    script: &str,
    verifier: &str,
    extra: &[&str],
) -> (PathBuf, PathBuf, std::process::Output) {
    run_swarm_arm_with_eval(root, script, verifier, extra, SAMPLE_EVAL)
}

fn run_swarm_arm_with_eval(
    root: &Path,
    script: &str,
    verifier: &str,
    extra: &[&str],
    eval: &str,
) -> (PathBuf, PathBuf, std::process::Output) {
    fs::create_dir_all(root).expect("create arm root");
    let repo = stage_sample_repo(root);
    let dump = root.join("dump");
    fs::create_dir_all(&dump).expect("create dump dir");
    let mock_nc = root.join("mock_swarm_nanocode.py");
    write_executable(&mock_nc, include_str!("fixtures/mock_swarm_nanocode.py"));
    let mut args = vec![
        "--cd",
        repo.to_str().unwrap(),
        "--nc",
        mock_nc.to_str().unwrap(),
        "--keep",
        "solver.py",
        "--eval",
        eval,
        "--min",
        "--unit",
        "cycles",
        "--no-referee",
        "--no-hint",
        "--yes",
    ];
    args.extend_from_slice(extra);
    args.push("Minimize cycles in solver.py");
    let out = Command::new(env!("CARGO_BIN_EXE_nanoflush"))
        .env("NANOFLUSH_TEST_SCRIPT", script)
        .env("NANOFLUSH_TEST_VERIFIER", verifier)
        .env("NANOFLUSH_TEST_DUMP", &dump)
        .args(&args)
        .output()
        .expect("run swarm arm");
    (repo, dump, out)
}

fn read_json_file(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).expect("read json file")).expect("parse json")
}

/// Event, leg, mechanism, score and "has an error" of one `archive.jsonl` line.
type ArchiveRow = (String, u64, Option<String>, Option<f64>, bool);

const ARCHIVE_SCRIPT: &str = r#"[
  [{"cycles": 900, "mech": "Loop   Unrolling"},
   {"cycles": 800, "mech": "table lookup", "answer": 41},
   {"cycles": 950}],
  [{"cycles": 700, "mech": "loop unrolling"}]
]"#;

#[test]
fn archive_flag_records_every_candidate_by_mechanism_and_feeds_a_digest_to_each_leg() {
    let root = make_temp_dir("archive");

    // Without --archive nothing is recorded and no kit is staged; `--mechanism` is still accepted.
    let (repo, dump, out) = run_swarm_arm(
        &root.join("default"),
        ARCHIVE_SCRIPT,
        "keep",
        &["--legs", "2"],
    );
    assert_run_ok(&out);
    assert!(!repo.join(".nanoflush/archive.jsonl").exists());
    assert!(!repo.join(".nanoflush/archive").exists());
    assert_eq!(
        read_json_file(&dump.join("kit-0.json")),
        serde_json::json!({})
    );
    let default_prompt = fs::read_to_string(dump.join("prompt-0.txt")).unwrap();
    assert!(!default_prompt.contains("Archive:"));
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(700.0)
    );

    let (repo, dump, out) = run_swarm_arm(
        &root.join("archive"),
        ARCHIVE_SCRIPT,
        "keep",
        &["--legs", "2", "--archive"],
    );
    assert_run_ok(&out);
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(700.0)
    );

    let records = read_json_lines(&repo.join(".nanoflush/archive.jsonl"));
    let summary: Vec<ArchiveRow> = records
        .iter()
        .map(|rec| {
            (
                rec["event"].as_str().unwrap().to_owned(),
                rec["leg"].as_u64().unwrap(),
                rec["mechanism"].as_str().map(str::to_owned),
                rec["score"].as_f64(),
                rec.get("error").is_some(),
            )
        })
        .collect();
    let lbl = |text: &str| Some(text.to_owned());
    assert_eq!(
        summary,
        vec![
            (
                "candidate".to_owned(),
                1,
                lbl("loop unrolling"),
                Some(900.0),
                false
            ),
            ("candidate".to_owned(), 1, lbl("table lookup"), None, true),
            ("candidate".to_owned(), 1, None, Some(950.0), false),
            ("verdict".to_owned(), 1, None, Some(900.0), false),
            (
                "candidate".to_owned(),
                2,
                lbl("loop unrolling"),
                Some(700.0),
                false
            ),
            ("verdict".to_owned(), 2, None, Some(700.0), false),
        ]
    );
    assert!(
        records[1]["error"]
            .as_str()
            .unwrap()
            .contains("wrong answer")
    );
    assert_eq!(
        records[3]["hash"], records[0]["hash"],
        "verdict names the leg's best candidate"
    );
    assert_eq!(records[3]["promoted"].as_bool(), Some(true));
    assert_eq!(records[3]["gate_rejected"].as_bool(), Some(false));

    // Every distinct candidate keeps its files, the failed one included.
    for (idx, cycles) in [(0, "900"), (1, "800"), (2, "950"), (4, "700")] {
        let file = repo
            .join(".nanoflush/archive")
            .join(records[idx]["hash"].as_str().unwrap())
            .join("solver.py");
        assert!(
            fs::read_to_string(&file).unwrap().contains(cycles),
            "{}",
            file.display()
        );
    }

    // Leg 1 sees an empty digest; leg 2 sees leg 1's candidates grouped by mechanism.
    let kit1 = read_json_file(&dump.join("kit-0.json"));
    assert!(
        kit1["ARCHIVE.md"]
            .as_str()
            .unwrap()
            .contains("No candidate has been evaluated yet.")
    );
    let kit2 = read_json_file(&dump.join("kit-1.json"));
    let digest = kit2["ARCHIVE.md"].as_str().unwrap();
    for row in [
        "| loop unrolling | 1 | 0 | 900 | 1 | 0 |",
        "| unlabelled | 1 | 0 | 950 | 0 | 0 |",
        "| table lookup | 1 | 1 | - | 0 | 0 |",
    ] {
        assert!(digest.contains(row), "missing {row:?} in:\n{digest}");
    }
    assert!(
        digest.find("loop unrolling").unwrap() < digest.find("table lookup").unwrap(),
        "rows are ordered best first"
    );

    // The prompt is the default prompt plus the kit and archive paragraphs.
    let prompt = fs::read_to_string(dump.join("prompt-0.txt")).unwrap();
    let added = prompt
        .strip_prefix(default_prompt.as_str())
        .expect("default prompt is a prefix");
    assert!(
        added.starts_with("\n\nKit: the read-only folder `kit/`"),
        "{added}"
    );
    assert!(added.contains("(`kit/ARCHIVE.md`)"), "{added}");
    assert!(
        added.contains("\n\nArchive: `kit/ARCHIVE.md` lists every mechanism"),
        "{added}"
    );
    assert!(
        added.contains("nanoclimb-eval --mechanism \"short name\""),
        "{added}"
    );
    let (_, legs) = read_history(&repo);
    assert_eq!(legs[0]["kit_files"].as_u64(), Some(1));

    // The digest sits next to a user kit; a kit that already has ARCHIVE.md is refused.
    let kit_dir = root.join("user-kit");
    fs::create_dir_all(&kit_dir).unwrap();
    fs::write(kit_dir.join("NOTES.md"), "notes\n").unwrap();
    let (_, dump, out) = run_swarm_arm(
        &root.join("with-kit"),
        ARCHIVE_SCRIPT,
        "keep",
        &[
            "--legs",
            "1",
            "--archive",
            "--kit",
            kit_dir.to_str().unwrap(),
        ],
    );
    assert_run_ok(&out);
    let kit = read_json_file(&dump.join("kit-0.json"));
    assert_eq!(kit["NOTES.md"].as_str(), Some("notes\n"));
    assert!(kit.get("ARCHIVE.md").is_some());
    fs::write(kit_dir.join("ARCHIVE.md"), "mine\n").unwrap();
    let (_, _, out) = run_swarm_arm(
        &root.join("kit-clash"),
        ARCHIVE_SCRIPT,
        "keep",
        &[
            "--legs",
            "1",
            "--archive",
            "--kit",
            kit_dir.to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("already contains `ARCHIVE.md`"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    drop(remove_tree_force(&root));
}

const MERGE_SCRIPT: &str = r#"[
  [{"cycles": 900, "mech": "unrolling"}, {"cycles": 940, "mech": "lookup table"}],
  [{"merge_minus": 100, "mech": "merge: unrolling + lookup table"}],
  [],
  []
]"#;

#[test]
fn merge_every_gives_a_leg_a_second_parent_from_a_different_mechanism() {
    let root = make_temp_dir("merge");

    let (repo, dump, out) = run_swarm_arm(
        &root.join("merge"),
        MERGE_SCRIPT,
        "keep",
        &["--legs", "4", "--archive", "--merge-every", "2"],
    );
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    assert_eq!(legs.len(), 4);
    let archive = read_json_lines(&repo.join(".nanoflush/archive.jsonl"));
    let hash_of = |cycles: f64| {
        archive
            .iter()
            .find(|rec| rec["event"] == "candidate" && rec["score"].as_f64() == Some(cycles))
            .unwrap()["hash"]
            .clone()
    };

    // Leg 1 and leg 3 are ordinary legs.
    for idx in [0, 2] {
        assert!(legs[idx].get("merge_parent").is_none());
        let kit = read_json_file(&dump.join(format!("kit-{idx}.json")));
        assert!(kit.get("merge_parent/solver.py").is_none());
        assert!(
            !fs::read_to_string(dump.join(format!("prompt-{idx}.txt")))
                .unwrap()
                .contains("Merge session")
        );
    }

    // Leg 2: the seed is the incumbent (900, "unrolling"); the second parent is the best archived
    // candidate built on another mechanism (940, "lookup table"), staged read-only in the kit.
    assert_eq!(legs[1]["merge_parent"], hash_of(940.0));
    assert_eq!(
        legs[1]["merge_parent_mechanism"].as_str(),
        Some("lookup table")
    );
    assert_eq!(legs[1]["kit_files"].as_u64(), Some(2));
    assert_eq!(
        read_json_file(&dump.join("seed-1.json"))["seed_cycles"].as_u64(),
        Some(900)
    );
    let kit = read_json_file(&dump.join("kit-1.json"));
    assert!(
        kit["merge_parent/solver.py"]
            .as_str()
            .unwrap()
            .contains("return 940")
    );
    let prompt = fs::read_to_string(dump.join("prompt-1.txt")).unwrap();
    assert!(
        prompt.contains(
            "Merge session: `kit/merge_parent/` holds a second valid candidate (score 940 cycles, \
             mechanism \"lookup table\") built on a different idea than your starting submission \
             (mechanism \"unrolling\")"
        ),
        "{prompt}"
    );
    assert!(prompt.contains("nanoclimb-eval --mechanism \"merge: unrolling + lookup table\""));
    // The merged candidate is promoted through the normal path and carries its second parent.
    assert_eq!(legs[1]["leg_best_score"].as_f64(), Some(800.0));
    assert_eq!(legs[1]["improved_incumbent"].as_bool(), Some(true));
    let merged = archive
        .iter()
        .find(|rec| rec["event"] == "candidate" && rec["leg"] == 2)
        .unwrap();
    assert_eq!(merged["merge_parent"], hash_of(940.0));
    assert!(String::from_utf8_lossy(&out.stderr).contains("leg 02 is a merge leg"));

    // Leg 4: the seed is now the merged candidate. The 900 candidate scores better than the 940
    // one, but it is a former incumbent (an ancestor of the seed), so it is not handed on.
    assert_eq!(legs[3]["merge_parent"], hash_of(940.0));
    assert_eq!(
        legs[3]["merge_parent_mechanism"].as_str(),
        Some("lookup table")
    );
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(800.0)
    );

    // A merge leg with nothing to merge with (empty archive) runs as an ordinary leg.
    let (repo, dump, out) = run_swarm_arm(
        &root.join("nothing-to-merge"),
        MERGE_SCRIPT,
        "keep",
        &["--legs", "1", "--archive", "--merge-every", "1"],
    );
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    assert!(legs[0].get("merge_parent").is_none());
    assert!(
        !fs::read_to_string(dump.join("prompt-0.txt"))
            .unwrap()
            .contains("Merge session")
    );

    for (bad, needle) in [
        (
            &["--merge-every", "2"][..],
            "--merge-every requires --archive",
        ),
        (
            &["--archive", "--merge-every", "0"][..],
            "--merge-every must be at least 1",
        ),
    ] {
        let (_, _, out) = run_swarm_arm(&root.join("bad"), MERGE_SCRIPT, "keep", bad);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains(needle));
        drop(remove_tree_force(&root.join("bad")));
    }

    drop(remove_tree_force(&root));
}

const VERIFIER_SCRIPT: &str = r#"[[{"cycles": 900, "mech": "unrolling"}]]"#;

#[test]
fn verifier_veto_requires_repeat_failure_and_a_passing_control() {
    let root = make_temp_dir("verifier-proof");
    for (case, failure, cap, reads, veto) in [
        ("repeat", "grep -q 900 solver.py && exit 2", "9", 3, true),
        ("control-failed", "exit 2", "9", 2, false),
        ("no-budget", "exit 2", "6", 0, false),
        (
            "partial-budget",
            "grep -q 900 solver.py && exit 2",
            "8",
            2,
            false,
        ),
        (
            "flaky",
            r#"if [ ! -f "$NANOFLUSH_TEST_DUMP/once" ]; then touch "$NANOFLUSH_TEST_DUMP/once"; exit 2; fi"#,
            "9",
            3,
            false,
        ),
    ] {
        // The mock writes this sentinel only after the screen and both paired reads.
        let eval = format!(
            r#"if [ -f "$NANOFLUSH_TEST_DUMP/verifier_calls" ]; then {failure}; fi
{SAMPLE_EVAL}"#
        );
        let (repo, _, out) = run_swarm_arm_with_eval(
            &root.join(case),
            VERIFIER_SCRIPT,
            "kill",
            &[
                "--legs",
                "1",
                "--paired-reads",
                "2",
                "--verifier",
                "--eval-budget",
                cap,
            ],
            &eval,
        );
        assert_run_ok(&out);
        let (gates, _) = read_history(&repo);
        let verdict = &gates[0]["verifier"];
        assert_eq!(verdict["replay"]["evals"], reads, "{case}");
        assert_eq!(verdict["replay"]["confirmed"], veto, "{case}");
        assert_eq!(verdict["verdict"], if veto { "kill" } else { "advisory" });
        assert_eq!(gates[0]["passed"], !veto);
        let status = read_status_json(&repo);
        assert_eq!(status["evals_used"], 6 + reads);
        assert_eq!(status["incumbent_score"], if veto { 1000.0 } else { 900.0 });
    }
    drop(remove_tree_force(&root));
}

#[test]
fn verifier_is_advisory_unless_the_evaluator_reproduces_a_failure() {
    let root = make_temp_dir("verifier");
    let gated = ["--legs", "1", "--paired-reads", "2"];
    let with_verifier = ["--legs", "1", "--paired-reads", "2", "--verifier"];

    // Paired gate alone: promoted, and the verifier is never called.
    let (repo, dump, out) = run_swarm_arm(&root.join("gate-only"), VERIFIER_SCRIPT, "kill", &gated);
    assert_run_ok(&out);
    let (gates, legs) = read_history(&repo);
    assert!(gates[0].get("verifier").is_none());
    assert!(!dump.join("verifier_calls").exists());
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(900.0)
    );
    let spent_without = legs[0]["spent_usd"].clone();

    // "keep": promoted; the verdict and its cost are recorded, and the cost is added to the leg.
    let (repo, dump, out) =
        run_swarm_arm(&root.join("keep"), VERIFIER_SCRIPT, "keep", &with_verifier);
    assert_run_ok(&out);
    let (gates, legs) = read_history(&repo);
    assert_eq!(gates.len(), 1);
    assert_eq!(gates[0]["passed"].as_bool(), Some(true));
    assert_eq!(gates[0]["verifier"]["verdict"].as_str(), Some("keep"));
    assert_eq!(
        gates[0]["verifier"]["reason"].as_str(),
        Some("gain is consistent across pairs")
    );
    assert!(gates[0]["verifier"].get("error").is_none());
    assert_eq!(legs[0]["improved_incumbent"].as_bool(), Some(true));
    assert_ne!(
        legs[0]["spent_usd"], spent_without,
        "verifier cost is charged to the leg"
    );
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(900.0)
    );
    assert_eq!(
        fs::read_to_string(dump.join("verifier_calls")).unwrap(),
        "1"
    );
    let prompt = fs::read_to_string(dump.join("verifier-prompt-0.txt")).unwrap();
    for needle in [
        "--- CHANGES: solver.py (- current best, + candidate,",
        "@@ current best line 1, candidate line 1 @@",
        "-    return 1000\n",
        "+    return 900\n",
        "--- CANDIDATE IN FULL: solver.py ---\n# candidate\ndef answer():",
        "pair 1: current best = 1000, candidate = 900, gain = +10.000%",
        "pair 2: current best = 1000, candidate = 900, gain = +10.000%",
        "Mean paired gain: +10.000%",
        "Score: lower is better.",
    ] {
        assert!(prompt.contains(needle), "missing {needle:?} in:\n{prompt}");
    }

    // "kill", an unreadable reply and a failed call cannot discard a passing candidate.
    for (mode, error_needle) in [
        ("kill", None),
        ("garbage", Some("no JSON verdict")),
        ("fail", Some("")),
    ] {
        let (repo, _, out) = run_swarm_arm(&root.join(mode), VERIFIER_SCRIPT, mode, &with_verifier);
        assert_run_ok(&out);
        let (gates, legs) = read_history(&repo);
        assert_eq!(gates.len(), 1, "{mode}");
        assert_eq!(gates[0]["mean_gain_pct"].as_f64(), Some(10.0), "{mode}");
        assert_eq!(gates[0]["passed"].as_bool(), Some(true), "{mode}");
        assert_eq!(
            gates[0]["verifier"]["verdict"].as_str(),
            Some("advisory"),
            "{mode}"
        );
        match error_needle {
            None => {
                assert_eq!(gates[0]["verifier"]["replay"]["evals"], 1);
                assert_eq!(gates[0]["verifier"]["replay"]["confirmed"], false);
                assert!(gates[0]["verifier"].get("error").is_none());
                assert_eq!(
                    gates[0]["verifier"]["reason"].as_str(),
                    Some("change only touches a comment")
                );
            }
            Some(needle) => assert!(
                gates[0]["verifier"]["error"]
                    .as_str()
                    .unwrap()
                    .contains(needle),
                "{mode}: {}",
                gates[0]["verifier"]
            ),
        }
        assert!(legs[0].get("gate_rejected").is_none());
        assert_eq!(
            legs[0]["improved_incumbent"].as_bool(),
            Some(true),
            "{mode}"
        );
        assert_eq!(
            read_status_json(&repo)["incumbent_score"].as_f64(),
            Some(900.0),
            "{mode}"
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("verifier ADVISORY"),
            "{mode}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        // Only a call that failed outright is tried a second time; a reply is final.
        assert_eq!(
            fs::read_to_string(root.join(mode).join("dump/verifier_calls")).unwrap(),
            if mode == "fail" { "2" } else { "1" },
            "{mode}"
        );
    }

    // With --rules-cmd the verifier is told which command enforces the task's rules.
    let (_, dump, out) = run_swarm_arm(
        &root.join("with-rules"),
        VERIFIER_SCRIPT,
        "keep",
        &[
            "--legs",
            "1",
            "--paired-reads",
            "2",
            "--verifier",
            "--rules-cmd",
            "test -f solver.py",
        ],
    );
    assert_run_ok(&out);
    assert!(
        fs::read_to_string(dump.join("verifier-prompt-0.txt"))
            .unwrap()
            .contains("which the candidate has already passed: `test -f solver.py`")
    );

    // A candidate the paired reads already refuse is never sent to the verifier.
    let (repo, dump, out) = run_swarm_arm(
        &root.join("bar"),
        VERIFIER_SCRIPT,
        "keep",
        &[
            "--legs",
            "1",
            "--paired-reads",
            "2",
            "--promote-bar",
            "50",
            "--verifier",
        ],
    );
    assert_run_ok(&out);
    let (gates, _) = read_history(&repo);
    assert_eq!(gates[0]["passed"].as_bool(), Some(false));
    assert!(gates[0].get("verifier").is_none());
    assert!(!dump.join("verifier_calls").exists());

    // With --archive an unsupported objection records a promotion.
    let (repo, _, out) = run_swarm_arm(
        &root.join("archived-kill"),
        VERIFIER_SCRIPT,
        "kill",
        &[
            "--legs",
            "1",
            "--paired-reads",
            "2",
            "--verifier",
            "--archive",
        ],
    );
    assert_run_ok(&out);
    let archive = read_json_lines(&repo.join(".nanoflush/archive.jsonl"));
    let verdict = archive
        .iter()
        .find(|rec| rec["event"] == "verdict")
        .unwrap();
    assert_eq!(verdict["promoted"].as_bool(), Some(true));
    assert_eq!(verdict["gate_rejected"].as_bool(), Some(false));

    let (_, _, out) = run_swarm_arm(&root.join("bad"), VERIFIER_SCRIPT, "keep", &["--verifier"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--verifier requires --paired-reads"));

    drop(remove_tree_force(&root));
}

const RULES_SCRIPT: &str = r#"[
  [{"cycles": 900, "mech": "banned trick", "note": "BANNED_IMPORT"}],
  [{"cycles": 950, "mech": "clean"}]
]"#;
const RULES_CMD: &str = "! grep -q BANNED_IMPORT solver.py";

#[test]
fn rules_cmd_must_exit_zero_before_a_candidate_is_promoted() {
    let root = make_temp_dir("rules-cmd");

    // Without the flag the banned candidate is promoted.
    let (repo, _, out) = run_swarm_arm(
        &root.join("default"),
        RULES_SCRIPT,
        "keep",
        &["--legs", "2"],
    );
    assert_run_ok(&out);
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(900.0)
    );
    assert!(read_rules_events(&repo).is_empty());
    let (_, legs) = read_history(&repo);
    assert!(legs[0].get("rules_rejected").is_none());

    // With it, leg 1's candidate is refused before any paired read, and leg 2's clean one passes.
    let (repo, _, out) = run_swarm_arm(
        &root.join("rules"),
        RULES_SCRIPT,
        "keep",
        &[
            "--legs",
            "2",
            "--rules-cmd",
            RULES_CMD,
            "--paired-reads",
            "2",
            "--archive",
        ],
    );
    assert_run_ok(&out);
    let (gates, legs) = read_history(&repo);
    let rules = read_rules_events(&repo);
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0]["leg"].as_u64(), Some(1));
    assert_eq!(rules[0]["stage"].as_str(), Some("leg_end"));
    assert_eq!(rules[0]["candidate_score"].as_f64(), Some(900.0));
    assert_eq!(rules[0]["passed"].as_bool(), Some(false));
    assert!(
        rules[0]["detail"]
            .as_str()
            .unwrap()
            .starts_with("exit status 1"),
        "{}",
        rules[0]
    );
    assert_eq!(rules[1]["passed"].as_bool(), Some(true));
    assert!(rules[1].get("detail").is_none());
    assert_eq!(legs[0]["rules_rejected"].as_bool(), Some(true));
    assert_eq!(legs[0]["improved_incumbent"].as_bool(), Some(false));
    assert_eq!(legs[0]["incumbent_after"].as_f64(), Some(1000.0));
    assert!(legs[1].get("rules_rejected").is_none());
    assert_eq!(legs[1]["improved_incumbent"].as_bool(), Some(true));
    assert_eq!(
        gates.len(),
        1,
        "the refused candidate never reaches the paired gate"
    );
    assert_eq!(gates[0]["leg"].as_u64(), Some(2));
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(950.0)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("REJECTED by rules command"));
    let archive = read_json_lines(&repo.join(".nanoflush/archive.jsonl"));
    let verdict = archive
        .iter()
        .find(|rec| rec["event"] == "verdict")
        .unwrap();
    assert_eq!(verdict["promoted"].as_bool(), Some(false));
    assert_eq!(verdict["gate_rejected"].as_bool(), Some(false));
    assert_eq!(verdict["rules_rejected"].as_bool(), Some(true));
    // The rules command is not an evaluation: 2 worker reads, 2 verification reads, 4 gate reads.
    assert_eq!(read_status_json(&repo)["evals_used"].as_u64(), Some(8));

    // A command that fails on the current best (here: a typo) stops the run before any leg.
    let (repo, dump, out) = run_swarm_arm(
        &root.join("broken-cmd"),
        RULES_SCRIPT,
        "keep",
        &["--legs", "1", "--rules-cmd", "no-such-linter solver.py"],
    );
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("--rules-cmd fails on the current best"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!dump.join("legs").exists(), "no worker was started");
    assert!(!repo.join(".nanoflush/history.jsonl").exists());

    // A rules-refused candidate is never handed to a merge leg as second parent, even when it
    // is the best-scoring candidate of another mechanism.
    let (repo, _, out) = run_swarm_arm(
        &root.join("no-refused-parent"),
        r#"[[{"cycles": 990, "mech": "clean"}, {"cycles": 900, "mech": "banned trick", "note": "BANNED_IMPORT"}], []]"#,
        "keep",
        &[
            "--legs",
            "2",
            "--rules-cmd",
            RULES_CMD,
            "--archive",
            "--merge-every",
            "2",
        ],
    );
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    assert_eq!(legs[0]["rules_rejected"].as_bool(), Some(true));
    assert_eq!(
        legs[1]["merge_parent_mechanism"].as_str(),
        Some("clean"),
        "the refused 900 candidate scores better than the clean 990 one, but must not be picked"
    );

    let (_, _, out) = run_swarm_arm(
        &root.join("bad"),
        RULES_SCRIPT,
        "keep",
        &["--rules-cmd", " "],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--rules-cmd must not be empty"));

    drop(remove_tree_force(&root));
}

#[test]
fn method_presets_switch_on_their_bundle_and_explicit_numbers_win() {
    let root = make_temp_dir("method");
    let kit_dir = root.join("user-kit");
    fs::create_dir_all(&kit_dir).unwrap();
    fs::write(kit_dir.join("NOTES.md"), "notes\n").unwrap();
    let kit = kit_dir.to_str().unwrap();
    let stderr_of = |out: &std::process::Output| String::from_utf8_lossy(&out.stderr).into_owned();

    // fork-and-flush with its defaults: kit, no hint, 8 evals per leg, 4 paired reads, bar 1%.
    let eight_steps = format!(
        "[[{}]]",
        (1..=8)
            .map(|step| format!("{{\"cycles\": {}}}", 1000 - step * 10))
            .collect::<Vec<_>>()
            .join(",")
    );
    let (repo, dump, out) = run_swarm_arm(
        &root.join("fork-and-flush"),
        &eight_steps,
        "keep",
        &["--legs", "1", "--method", "fork-and-flush", "--kit", kit],
    );
    assert_run_ok(&out);
    let log = stderr_of(&out);
    assert!(
        log.contains("rules · method fork-and-flush · kit ")
            && log.contains(" · no hint · 8 evals per leg · 4 paired reads, bar 1%\n"),
        "{log}"
    );
    let (gates, legs) = read_history(&repo);
    assert_eq!(legs[0]["stop_reason"].as_str(), Some("eval_budget_reached"));
    assert_eq!(legs[0]["worker_evals"].as_u64(), Some(8));
    assert_eq!(legs[0]["kit_files"].as_u64(), Some(1));
    assert!(legs[0]["target_hint"].is_null());
    assert_eq!(gates[0]["reads_requested"].as_u64(), Some(4));
    assert_eq!(gates[0]["bar_pct"].as_f64(), Some(1.0));
    assert!(gates[0].get("verifier").is_none());
    assert!(!repo.join(".nanoflush/archive.jsonl").exists());
    assert_eq!(
        read_json_file(&dump.join("kit-0.json"))["NOTES.md"].as_str(),
        Some("notes\n")
    );
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(920.0)
    );

    // swarm-evolve with its defaults: archive, merge every 3, 4 paired reads, bar 1%, verifier.
    let (repo, _, out) = run_swarm_arm(
        &root.join("swarm-evolve"),
        VERIFIER_SCRIPT,
        "keep",
        &["--legs", "1", "--method", "swarm-evolve"],
    );
    assert_run_ok(&out);
    assert!(
        stderr_of(&out).contains(
            "rules · method swarm-evolve · no hint · 4 paired reads, bar 1% · verifier · archive · merge every 3 legs\n"
        ),
        "{}",
        stderr_of(&out)
    );
    let (gates, legs) = read_history(&repo);
    assert_eq!(gates[0]["reads_requested"].as_u64(), Some(4));
    assert_eq!(gates[0]["verifier"]["verdict"].as_str(), Some("keep"));
    assert!(repo.join(".nanoflush/archive.jsonl").exists());
    assert!(
        legs[0].get("worker_evals").is_none(),
        "swarm-evolve sets no leg budget"
    );

    // Both methods at once; numbers given by their own flags win over the presets' defaults.
    let (repo, _, out) = run_swarm_arm(
        &root.join("both"),
        VERIFIER_SCRIPT,
        "keep",
        &[
            "--legs",
            "1",
            "--method",
            "swarm-evolve,fork-and-flush",
            "--kit",
            kit,
            "--evals-per-leg",
            "1",
            "--paired-reads",
            "2",
            "--merge-every",
            "5",
        ],
    );
    assert_run_ok(&out);
    let log = stderr_of(&out);
    assert!(
        log.contains("rules · method fork-and-flush + swarm-evolve · kit "),
        "{log}"
    );
    assert!(
        log.contains(" · no hint · 1 evals per leg · 2 paired reads, bar 1% · verifier · archive · merge every 5 legs\n"),
        "{log}"
    );
    let (gates, legs) = read_history(&repo);
    assert_eq!(gates[0]["reads_requested"].as_u64(), Some(2));
    assert_eq!(legs[0]["worker_evals"].as_u64(), Some(1));
    assert_eq!(
        legs[0]["kit_files"].as_u64(),
        Some(2),
        "user kit plus the archive digest"
    );

    // No method: only the flag the test helper always passes (--no-hint) is listed.
    let (_, _, out) = run_swarm_arm(
        &root.join("plain"),
        VERIFIER_SCRIPT,
        "keep",
        &["--legs", "1"],
    );
    assert_run_ok(&out);
    assert!(
        stderr_of(&out).contains("nanoflush: rules · no hint\n"),
        "{}",
        stderr_of(&out)
    );

    for (bad, needle) in [
        (
            &["--method", "fork-and-flush"][..],
            "--method fork-and-flush needs --kit DIR",
        ),
        (
            &["--method", "hill-climb"][..],
            "unknown --method \"hill-climb\"",
        ),
        (
            &[
                "--method",
                "fork-and-flush",
                "--kit",
                kit,
                "--hint-first-leg",
            ][..],
            "cannot set both --no-hint and --hint-first-leg",
        ),
    ] {
        let (_, _, out) = run_swarm_arm(&root.join("bad"), VERIFIER_SCRIPT, "keep", bad);
        assert!(!out.status.success());
        assert!(stderr_of(&out).contains(needle), "{}", stderr_of(&out));
        drop(remove_tree_force(&root.join("bad")));
    }

    drop(remove_tree_force(&root));
}

/// Resumes the run in `arm_root` (started by [`run_swarm_arm`]) with `nanoflush run`, one more leg.
fn resume_swarm_arm(arm_root: &Path, script: &str, extra: &[&str]) -> std::process::Output {
    let repo = arm_root.join("repo");
    let mock_nc = arm_root.join("mock_swarm_nanocode.py");
    let mut args = vec![
        "run",
        "--cd",
        repo.to_str().unwrap(),
        "--nc",
        mock_nc.to_str().unwrap(),
        "--no-referee",
        "--legs",
        "1",
    ];
    args.extend_from_slice(extra);
    Command::new(env!("CARGO_BIN_EXE_nanoflush"))
        .env("NANOFLUSH_TEST_SCRIPT", script)
        .env("NANOFLUSH_TEST_VERIFIER", "keep")
        .env("NANOFLUSH_TEST_DUMP", arm_root.join("dump"))
        .args(&args)
        .output()
        .expect("resume swarm arm")
}

const PERSIST_SCRIPT: &str = r#"[
  [{"cycles": 900, "mech": "a"}],
  [{"cycles": 800, "mech": "a"}],
  [{"cycles": 700, "mech": "a"}]
]"#;

#[test]
fn fork_rules_are_recorded_reused_on_resume_and_cannot_be_changed_by_accident() {
    let root = make_temp_dir("persist");
    let stderr_of = |out: &std::process::Output| String::from_utf8_lossy(&out.stderr).into_owned();
    let state_of = |repo: &Path| read_json_file(&repo.join(".nanoflush/state.json"));

    // Leg 1 is started with rules; they are recorded in state.json and shown by `status`.
    let arm = root.join("rules");
    let (repo, _, out) = run_swarm_arm(
        &arm,
        PERSIST_SCRIPT,
        "keep",
        &["--legs", "1", "--paired-reads", "2", "--archive"],
    );
    assert_run_ok(&out);
    let recorded = serde_json::json!({"paired_reads": 2, "archive": true, "no_hint": true});
    assert_eq!(state_of(&repo)["fork_settings"], recorded);
    assert_eq!(read_status_json(&repo)["fork_settings"], recorded);

    // Leg 2: resumed with no rule flags at all, the recorded rules are in force again.
    let out = resume_swarm_arm(&arm, PERSIST_SCRIPT, &[]);
    assert_run_ok(&out);
    let log = stderr_of(&out);
    assert!(
        log.contains("resuming with the rules this run was started with"),
        "{log}"
    );
    assert!(
        log.contains("rules · no hint · 2 paired reads, bar 0% · archive\n"),
        "{log}"
    );
    let (gates, legs) = read_history(&repo);
    assert_eq!((gates.len(), legs.len()), (2, 2));
    assert!(
        legs[1]["target_hint"].is_null(),
        "the recorded --no-hint still applies"
    );
    let archive = read_json_lines(&repo.join(".nanoflush/archive.jsonl"));
    assert!(
        archive
            .iter()
            .any(|rec| rec["leg"] == 2 && rec["event"] == "candidate")
    );
    assert_eq!(state_of(&repo)["fork_settings"], recorded);

    // Repeating the same rules is fine too, but different ones are refused and nothing runs.
    let out = resume_swarm_arm(&arm, PERSIST_SCRIPT, &["--paired-reads", "3"]);
    assert!(!out.status.success());
    let log = stderr_of(&out);
    assert!(
        log.contains("this run was started with other rules."),
        "{log}"
    );
    assert!(
        log.contains("recorded: no hint · 2 paired reads, bar 0% · archive"),
        "{log}"
    );
    assert!(log.contains("given:    3 paired reads, bar 0%"), "{log}");
    assert!(log.contains("--change-rules"), "{log}");
    assert_eq!(read_history(&repo).1.len(), 2);
    assert_eq!(state_of(&repo)["fork_settings"], recorded);

    // --change-rules switches deliberately; the new rules replace the recorded ones
    // (the archive is off from here on).
    let out = resume_swarm_arm(
        &arm,
        PERSIST_SCRIPT,
        &["--paired-reads", "3", "--no-hint", "--change-rules"],
    );
    assert_run_ok(&out);
    let (gates, legs) = read_history(&repo);
    assert_eq!(legs.len(), 3);
    assert_eq!(gates[2]["reads_requested"].as_u64(), Some(3));
    assert_eq!(
        state_of(&repo)["fork_settings"],
        serde_json::json!({"paired_reads": 3, "no_hint": true})
    );
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(700.0)
    );
    // The switch leaves a line in the ledger, placed after the legs run under the old rules.
    let changes = |repo: &Path| -> Vec<Value> {
        read_json_lines(&repo.join(".nanoflush/history.jsonl"))
            .into_iter()
            .filter(|line| line["event"] == "rules_changed")
            .collect()
    };
    let logged = changes(&repo);
    assert_eq!(logged.len(), 1);
    assert_eq!(logged[0]["after_leg"].as_u64(), Some(2));
    assert_eq!(logged[0]["from"], recorded);
    assert_eq!(
        logged[0]["to"],
        serde_json::json!({"paired_reads": 3, "no_hint": true})
    );

    // --eval-budget is a property of the experiment, not a rule: given alone it is accepted
    // without --change-rules, keeps every recorded rule, and is logged as well.
    let out = resume_swarm_arm(&arm, PERSIST_SCRIPT, &["--eval-budget", "500"]);
    assert_run_ok(&out);
    assert_eq!(
        state_of(&repo)["fork_settings"],
        serde_json::json!({"paired_reads": 3, "no_hint": true, "eval_budget": 500})
    );
    assert_eq!(read_history(&repo).1.len(), 4);
    assert_eq!(changes(&repo).len(), 2);

    // A run started as upstream records nothing, resumes as upstream, and refuses rule flags.
    let arm = root.join("upstream");
    let (repo, _, out) =
        run_budget_arm(&arm, "step", SAMPLE_EVAL, &["--legs", "1", "--no-referee"]);
    assert_run_ok(&out);
    assert!(state_of(&repo).get("fork_settings").is_none());
    let resume = |extra: &[&str]| {
        let mut args = vec![
            "run".to_owned(),
            "--cd".to_owned(),
            repo.to_str().unwrap().to_owned(),
            "--nc".to_owned(),
            arm.join("mock_budget_nanocode.py")
                .to_str()
                .unwrap()
                .to_owned(),
            "--no-referee".to_owned(),
            "--legs".to_owned(),
            "1".to_owned(),
        ];
        args.extend(extra.iter().map(|arg| (*arg).to_owned()));
        Command::new(env!("CARGO_BIN_EXE_nanoflush"))
            .env("NANOFLUSH_TEST_WORKER_MODE", "step")
            .env("NANOFLUSH_TEST_DUMP", arm.join("dump"))
            .args(&args)
            .output()
            .expect("resume upstream arm")
    };
    let out = resume(&["--paired-reads", "2"]);
    assert!(!out.status.success());
    assert!(
        stderr_of(&out).contains("recorded: none (upstream behaviour)"),
        "{}",
        stderr_of(&out)
    );
    let out = resume(&[]);
    assert_run_ok(&out);
    assert!(!stderr_of(&out).contains("rules ·"));
    assert!(state_of(&repo).get("fork_settings").is_none());
    assert!(read_history(&repo).0.is_empty());
    assert_eq!(read_history(&repo).1.len(), 2);

    drop(remove_tree_force(&root));
}

#[test]
fn a_candidate_refused_by_the_gate_is_not_read_against_the_same_incumbent_again() {
    let root = make_temp_dir("gate-memory");
    // Both legs hand in the very same file; the 50% bar refuses it the first time.
    let (repo, _, out) = run_swarm_arm(
        &root.join("refused-twice"),
        r#"[[{"cycles": 900}], [{"cycles": 900}]]"#,
        "keep",
        &["--legs", "2", "--paired-reads", "2", "--promote-bar", "50"],
    );
    assert_run_ok(&out);
    let (gates, legs) = read_history(&repo);
    assert_eq!(
        gates.len(),
        1,
        "leg 2 must not spend paired reads on a known refusal"
    );
    assert_eq!(gates[0]["leg"].as_u64(), Some(1));
    for leg in &legs {
        assert_eq!(leg["gate_rejected"].as_bool(), Some(true));
        assert_eq!(leg["improved_incumbent"].as_bool(), Some(false));
    }
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("already refused against this incumbent -> REJECT (no reads)")
    );
    let state = read_json_file(&repo.join(".nanoflush/state.json"));
    assert_eq!(state["refused_pairs"].as_array().unwrap().len(), 1);
    // Leg 1: 1 worker read, 1 verification, 4 gate reads. Leg 2: 1 worker read, 1 verification.
    assert_eq!(read_status_json(&repo)["evals_used"].as_u64(), Some(8));
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(1000.0)
    );

    // Without the gate nothing is remembered.
    let (repo, _, out) = run_swarm_arm(
        &root.join("no-gate"),
        r#"[[{"cycles": 900}]]"#,
        "keep",
        &["--legs", "1"],
    );
    assert_run_ok(&out);
    assert!(
        read_json_file(&repo.join(".nanoflush/state.json"))
            .get("refused_pairs")
            .is_none()
    );

    drop(remove_tree_force(&root));
}

#[test]
fn a_budget_leg_that_only_re_read_its_seed_spends_no_verification_read() {
    let root = make_temp_dir("seed-reread");
    // The worker spends its one evaluation on the unchanged starting file.
    let (repo, _, out) = run_swarm_arm(
        &root.join("arm"),
        r#"[[{"cycles": 1000, "untouched": true}]]"#,
        "keep",
        &["--legs", "1", "--evals-per-leg", "1"],
    );
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    assert_eq!(legs[0]["worker_evals"].as_u64(), Some(1));
    assert_eq!(legs[0]["improved_incumbent"].as_bool(), Some(false));
    assert_eq!(
        read_status_json(&repo)["evals_used"].as_u64(),
        Some(1),
        "the seed is already verified; the host must not read it again"
    );
    drop(remove_tree_force(&root));
}

#[test]
fn noise_reads_measure_the_evaluator_and_change_no_decision() {
    let root = make_temp_dir("noise-reads");
    let stderr_of = |out: &std::process::Output| String::from_utf8_lossy(&out.stderr).into_owned();
    let events_of = |repo: &Path| -> Vec<Value> {
        read_json_lines(&repo.join(".nanoflush/history.jsonl"))
            .into_iter()
            .filter(|line| line["event"] == "noise_calibration")
            .collect()
    };

    // Noisy evaluator: five reads of the unchanged starter show the spread.
    let (repo, out) = run_noisy_toy_arm(
        &root.join("noisy"),
        "noop",
        &[
            "--noise-reads",
            "5",
            "--paired-reads",
            "6",
            "--promote-bar",
            "1",
        ],
    );
    assert_run_ok(&out);
    let status = read_status_json(&repo);
    let noise = &status["noise"];
    assert_eq!(noise["reads"].as_u64(), Some(5));
    let (mean, sd_pct) = (
        noise["mean"].as_f64().unwrap(),
        noise["sd_pct"].as_f64().unwrap(),
    );
    assert!((mean - NOISY_TOY_TRUE_BASELINE).abs() < NOISY_TOY_TRUE_BASELINE * 0.1);
    assert!(sd_pct > 0.1 && sd_pct < 10.0, "sd {sd_pct}%");
    assert!(noise["min"].as_f64().unwrap() < mean && mean < noise["max"].as_f64().unwrap());
    let events = events_of(&repo);
    assert_eq!(events.len(), 1);
    let scores: Vec<f64> = events[0]["scores"]
        .as_array()
        .unwrap()
        .iter()
        .map(|score| score.as_f64().unwrap())
        .collect();
    assert_eq!(scores.len(), 5);
    assert!((scores.iter().sum::<f64>() / 5.0 - mean).abs() < 1e-9);
    assert_eq!(events[0]["after_leg"].as_u64(), Some(0));
    let log = stderr_of(&out);
    assert!(
        log.contains("nanoflush: noise · 5 reads of the current best: mean "),
        "{log}"
    );
    assert!(
        log.contains(
            "a candidate that changes nothing would clear 6 paired reads at bar 1% about "
        ),
        "{log}"
    );
    // The measurement decides nothing: the comment-only candidate is still refused by the gate,
    // the recorded score is untouched, and the calibration reads are not in `evals_used`.
    assert_eq!(status["incumbent_score"], status["baseline_score"]);
    assert_eq!(
        status["completed_legs"][0]["gate_rejected"].as_bool(),
        Some(true)
    );
    let (gates, legs) = read_history(&repo);
    assert_eq!((gates.len(), legs.len()), (1, 1));

    // Deterministic evaluator: no spread, so a no-change candidate never clears a positive bar.
    let (repo, _, out) = run_swarm_arm(
        &root.join("exact"),
        r"[[]]",
        "keep",
        &[
            "--legs",
            "1",
            "--noise-reads",
            "3",
            "--paired-reads",
            "2",
            "--promote-bar",
            "1",
        ],
    );
    assert_run_ok(&out);
    let noise = read_status_json(&repo)["noise"].clone();
    assert_eq!(noise["sd_pct"].as_f64(), Some(0.0));
    assert_eq!(noise["mean"].as_f64(), Some(1000.0));
    assert!(stderr_of(&out).contains("sd 0.000% (min 1000, max 1000) · a candidate that changes nothing would clear 2 paired reads at bar 1% about 0.0% of the time"), "{}", stderr_of(&out));
    assert_eq!(read_status_json(&repo)["evals_used"].as_u64(), Some(0));

    // A later run without the flag keeps and reprints the recorded measurement; no new reads.
    let out = resume_swarm_arm(&root.join("exact"), r"[[], []]", &[]);
    assert_run_ok(&out);
    assert!(stderr_of(&out).contains("nanoflush: noise · 3 reads"));
    assert_eq!(events_of(&repo).len(), 1);

    // Without the flag nothing is measured or printed.
    let (repo, _, out) = run_swarm_arm(&root.join("off"), r"[[]]", "keep", &["--legs", "1"]);
    assert_run_ok(&out);
    assert!(read_status_json(&repo)["noise"].is_null());
    assert!(!stderr_of(&out).contains("noise ·"));

    let (_, _, out) = run_swarm_arm(&root.join("bad"), r"[[]]", "keep", &["--noise-reads", "1"]);
    assert!(!out.status.success());
    assert!(stderr_of(&out).contains("--noise-reads must be between 2 and 1000"));

    drop(remove_tree_force(&root));
}

#[test]
fn rc2_skips_duplicates_before_charging_and_preserves_indentation() {
    let root = make_temp_dir("rc2-dedup");
    let (repo, dump, out) = run_swarm_arm(
        &root,
        r#"[
        [{"cycles":1000,"untouched":true,"python_alias":true},
         {"cycles":900}, {"cycles":900,"override":true},
         {"cycles":900,"indent":true,"override":true},
         {"cycles":940}, {"cycles":900}, {"cycles":800}]
    ]"#,
        "keep",
        &[
            "--legs",
            "1",
            "--rc2",
            "--evals-per-leg",
            "5",
            "--eval-budget",
            "6",
        ],
    );
    assert_run_ok(&out);
    assert!(dump.join("python-ok").exists());
    let prompt = fs::read_to_string(dump.join("prompt-0.txt")).unwrap();
    assert!(!prompt.contains("confirm your baseline"));
    let lines = read_json_lines(&dump.join("evals.log"));
    for i in [0, 2, 5] {
        assert!(
            lines[i]["stderr"]
                .as_str()
                .unwrap()
                .contains("No evaluation used"),
            "{lines:?}"
        );
    }
    assert!(
        lines[4]["stderr"]
            .as_str()
            .unwrap()
            .contains("different structure")
    );
    let records = read_json_lines(&repo.join(".nanoflush/archive.jsonl"));
    assert_ne!(records[0]["hash"], records[1]["hash"]);
    let state = read_json_file(&repo.join(".nanoflush/state.json"));
    assert_eq!(state["fork_settings"]["rc2"], true);
    assert_eq!(state["fork_settings"]["archive"], true);
    assert_eq!(state["evals_used"], 5);
    assert_eq!(state["incumbent_score"].as_f64(), Some(800.0));
    let (_, legs) = read_history(&repo);
    assert_eq!(legs[0]["worker_evals"], 4);
    drop(remove_tree_force(&root));
}

#[test]
fn rc2_carries_failure_notes_and_skips_redundant_merges() {
    let root = make_temp_dir("rc2-merge");
    let (repo, dump, out) = run_swarm_arm(
        &root,
        r#"[
        [{"cycles":900,"mech":"first"},{"cycles":900,"mech":"renamed","note":"label only"},
         {"cycles":850,"answer":41,"mech":"shuffle"}],
        [{"cycles":800,"mech":"new layout"},{"cycles":820,"mech":"lookup"}],
        [{"cycles":700,"mech":"combined"}]
    ]"#,
        "keep",
        &["--legs", "3", "--rc2", "--merge-every", "1"],
    );
    assert_run_ok(&out);
    let second = read_json_file(&dump.join("kit-1.json"));
    let notes = second["ARCHIVE.md"].as_str().unwrap();
    assert!(notes.contains("shuffle") && notes.contains("wrong answer"));
    assert!(
        second["failed_attempt/solver.py"]
            .as_str()
            .unwrap()
            .contains("return 41")
    );
    assert!(second.get("merge_parent/solver.py").is_none());
    let third = read_json_file(&dump.join("kit-2.json"));
    assert!(
        third["merge_parent/solver.py"]
            .as_str()
            .unwrap()
            .contains("820")
    );
    let (_, legs) = read_history(&repo);
    assert!(legs[1].get("merge_parent").is_none());
    assert_eq!(legs[2]["merge_parent_mechanism"], "lookup");
    drop(remove_tree_force(&root));
}

#[test]
fn rc2_resumes_an_unfinished_repair_inside_one_leg() {
    let root = make_temp_dir("rc2-repair");
    let (repo, dump, out) = run_swarm_arm(
        &root,
        r#"[
        [{"cycles":700,"answer":41,"mech":"blocked","wait":true}],
        [{"cycles":700,"mech":"blocked","repair":true}]
    ]"#,
        "keep",
        &[
            "--legs",
            "1",
            "--rc2",
            "--evals-per-leg",
            "2",
            "--leg-timeout",
            "8",
        ],
    );
    assert_run_ok(&out);
    assert!(dump.join("resumed").exists());
    let (_, legs) = read_history(&repo);
    assert_eq!(legs.len(), 1);
    assert_eq!(legs[0]["turns"], 2);
    assert_eq!(legs[0]["worker_evals"], 2);
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(700.0)
    );
    drop(remove_tree_force(&root));
}

#[test]
fn rc2_resume_reuses_rules_and_retires_resolved_failures() {
    let root = make_temp_dir("rc2-persist");
    let script = r#"[
        [{"cycles":900,"mech":"packing","answer":41}],
        [{"cycles":900,"mech":"packing"}],
        [{"cycles":800,"mech":"pipeline"}]
    ]"#;
    let (repo, dump, out) = run_swarm_arm(&root, script, "keep", &["--legs", "1", "--rc2"]);
    assert_run_ok(&out);
    assert_run_ok(&resume_swarm_arm(&root, script, &[]));
    assert_run_ok(&resume_swarm_arm(&root, script, &[]));
    assert_eq!(read_status_json(&repo)["fork_settings"]["rc2"], true);
    assert!(
        read_json_file(&dump.join("kit-1.json"))
            .get("failed_attempt/solver.py")
            .is_some()
    );
    let third = read_json_file(&dump.join("kit-2.json"));
    assert!(third.get("failed_attempt/solver.py").is_none());
    assert!(
        !third["ARCHIVE.md"]
            .as_str()
            .unwrap()
            .contains("wrong answer")
    );
    drop(remove_tree_force(&root));
}

#[test]
fn rc2_repair_is_triggered_by_a_failure_after_the_boundary() {
    let root = make_temp_dir("rc2-late");
    let (repo, dump, out) = run_swarm_arm(
        &root,
        r#"[
        [{"cycles":900},{"cycles":700,"answer":41,"delay":6.2,"wait":true}],
        [{"cycles":700,"repair":true}]
    ]"#,
        "keep",
        &[
            "--legs",
            "1",
            "--rc2",
            "--evals-per-leg",
            "3",
            "--eval-budget",
            "4",
            "--leg-timeout",
            "8",
        ],
    );
    assert_run_ok(&out);
    assert!(dump.join("resumed").exists());
    let (_, legs) = read_history(&repo);
    assert_eq!(legs[0]["turns"], 2);
    assert_eq!(legs[0]["worker_evals"], 3);
    assert_eq!(read_status_json(&repo)["evals_used"], 4);
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(700.0)
    );
    drop(remove_tree_force(&root));
}

#[test]
fn rc2_does_not_interrupt_a_successful_retry_at_the_boundary() {
    let root = make_temp_dir("rc2-healthy");
    let (repo, dump, out) = run_swarm_arm(
        &root,
        r#"[
        [{"cycles":900,"answer":41},{"cycles":850},{"cycles":700,"delay":6.2}]
    ]"#,
        "keep",
        &[
            "--legs",
            "1",
            "--rc2",
            "--evals-per-leg",
            "4",
            "--eval-budget",
            "5",
            "--leg-timeout",
            "8",
        ],
    );
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    assert_eq!(legs[0]["turns"], 1);
    assert!(!dump.join("prompt-1.txt").exists());
    assert_eq!(legs[0]["worker_evals"], 3);
    assert_eq!(read_status_json(&repo)["evals_used"], 4);
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(700.0)
    );
    drop(remove_tree_force(&root));
}

#[test]
fn rc2_passes_a_draft_to_the_next_session_without_scoring_it() {
    let root = make_temp_dir("rc2-draft");
    let (repo, dump, out) = run_swarm_arm(
        &root,
        r#"[
        [{"cycles":900},{"cycles":150,"draft":true}],[],
        [{"cycles":800}],[]
    ]"#,
        "keep",
        &["--legs", "2", "--rc2", "--evals-per-leg", "4"],
    );
    assert_run_ok(&out);
    let kit = read_json_file(&dump.join("kit-2.json"));
    assert!(
        kit["unfinished/solver.py"]
            .as_str()
            .unwrap()
            .contains("return 150")
    );
    assert_eq!(
        read_json_file(&dump.join("seed-2.json"))["seed_cycles"],
        900
    );
    assert_eq!(
        read_status_json(&repo)["incumbent_score"].as_f64(),
        Some(800.0)
    );
    assert_eq!(read_status_json(&repo)["evals_used"], 4);
    assert_eq!(
        read_json_lines(&repo.join(".nanoflush/archive.jsonl"))
            .iter()
            .filter(|r| r["event"] == "candidate")
            .count(),
        2
    );
    drop(remove_tree_force(&root));
}

/// Worker for the `--fork` tests. `NANOFLUSH_TEST_SCRIPT` maps a slot to one step per leg it
/// runs: `cycles` to submit, `delay` before submitting, `answer`, or `crash` to die at once.
/// Legs with `meet: N` wait until N workers are running, which proves they overlap.
const FORK_MOCK: &str = r#"#!/usr/bin/env python3
import json, os, pathlib, re, subprocess, sys, time
args = sys.argv[1:]
os.chdir(args[args.index("-C") + 1])
sys.stdin.read()
dump = pathlib.Path(os.environ["NANOFLUSH_TEST_DUMP"])
slot = int(os.environ["NANOCLIMB_WORKER_SLOT"])
def emit(seq, kind, payload):
    print(json.dumps({"protocol_version": 1, "request_id": "r", "seq": seq, "type": kind, "payload": payload}), flush=True)
turn = len(list(dump.glob(f"start-{slot}-*")))
seed = int(re.search(r"return (\d+)\s*$", open("solver.py").read()).group(1))
(dump / f"start-{slot}-{turn}").write_text(json.dumps({"slot": slot, "turn": turn, "seed": seed, "start": time.time(), "resumed": "--resume" in args}))
steps = json.loads(os.environ["NANOFLUSH_TEST_SCRIPT"]).get(str(slot), [])
step = steps[turn] if turn < len(steps) else {}
if step.get("crash"):
    sys.exit(3)
emit(1, "input.accepted", {"session_id": f"s{slot}-{turn}", "turn_id": "t", "item_id": "i", "kind": "prompt"})
if "meet" in step:
    deadline = time.time() + 60
    while len(list(dump.glob("start-*-0"))) < step["meet"]:
        assert time.time() < deadline, "the branches of a round did not overlap"
        time.sleep(0.02)
time.sleep(step.get("delay", 0))
if "cycles" in step:
    open("solver.py", "w").write(f"def answer():\n    return {step.get('answer', 42)}\n\ndef cycles():\n    return {step['cycles']}\n")
    subprocess.run(["nanoclimb-eval"], capture_output=True)
    emit(2, "tool.call", {"call_id": "c", "tool": "Bash", "arguments": {"command": "nanoclimb-eval"}, "model_call_index": 1})
cost = step.get("cost", 0.25)
(dump / f"end-{slot}-{turn}").write_text(str(time.time()))
emit(3, "model.call.completed", {"call_index": 1, "model": "claude-opus-5-5", "usage": {"input_tokens": 500, "output_tokens": 50, "cost": cost}})
emit(4, "run.completed", {"status": "completed", "cost_usd": cost})
"#;

fn run_fork_arm(root: &Path, script: &str, extra: &[&str]) -> (PathBuf, std::process::Output) {
    fs::create_dir_all(root.join("dump")).expect("create fork dump");
    let repo = root.join("repo");
    if !repo.is_dir() {
        stage_sample_repo(root);
    }
    let mock = root.join("mock_fork.py");
    write_executable(&mock, FORK_MOCK);
    let mut args = vec![
        "--cd",
        repo.to_str().unwrap(),
        "--nc",
        mock.to_str().unwrap(),
        "--keep",
        "solver.py",
        "--eval",
        SAMPLE_EVAL,
        "--min",
        "--unit",
        "cycles",
        "--no-referee",
    ];
    args.extend_from_slice(extra);
    args.push("Minimize cycles");
    let out = Command::new(env!("CARGO_BIN_EXE_nanoflush"))
        .env("NANOFLUSH_TEST_SCRIPT", script)
        .env("NANOFLUSH_TEST_DUMP", root.join("dump"))
        .args(&args)
        .output()
        .expect("run fork arm");
    (repo, out)
}

fn fork_start(root: &Path, slot: u32, turn: u32) -> Value {
    read_json_file(&root.join(format!("dump/start-{slot}-{turn}")))
}

fn fork_end(root: &Path, slot: u32, turn: u32) -> f64 {
    fs::read_to_string(root.join(format!("dump/end-{slot}-{turn}")))
        .expect("read branch end")
        .parse()
        .expect("branch end is a time")
}

#[test]
fn fork_round_runs_together_waits_for_all_and_continues_the_best_branch() {
    let root = make_temp_dir("fork-round");
    // Slot 0 finishes first with 705. Slot 3 finishes last with 700, which is under the 10% bar
    // against 705: promoting in finishing order would keep 705.
    let script = r#"{
        "0": [{"meet": 4, "cycles": 705}, {"cycles": 690}],
        "1": [{"meet": 4, "cycles": 900}],
        "2": [{"meet": 4, "cycles": 100, "answer": 41}],
        "3": [{"meet": 4, "delay": 1.5, "cycles": 700}, {"cycles": 500}]
    }"#;
    let (repo, out) = run_fork_arm(
        &root,
        script,
        &[
            "--no-hint",
            "--fork",
            "4",
            "--legs",
            "8",
            "--paired-reads",
            "2",
            "--promote-bar",
            "10",
        ],
    );
    assert_run_ok(&out);
    let slowest = fork_end(&root, 3, 0);
    for slot in 0..4 {
        assert_eq!(fork_start(&root, slot, 0)["seed"], 1000);
        let next = fork_start(&root, slot, 1);
        assert_eq!(next["seed"], 700, "round 2 continues the best branch");
        assert!(next["start"].as_f64().unwrap() > slowest);
    }
    let status = read_status_json(&repo);
    assert_eq!(status["incumbent_score"], 500.0);
    let (gates, legs) = read_history(&repo);
    let rounds: Vec<_> = legs
        .iter()
        .map(|leg| leg["fork_round"].as_u64().unwrap())
        .collect();
    assert_eq!(rounds, [1, 1, 1, 1, 2, 2, 2, 2]);
    let winners: Vec<_> = legs
        .iter()
        .filter(|leg| leg["improved_incumbent"] == true)
        .map(|leg| leg["leg_best_score"].as_f64().unwrap())
        .collect();
    assert_eq!(winners, [700.0, 500.0]);
    assert_eq!(gates.len(), 2, "only the best branch of a round is re-read");
    // Assigning a round must not wait on siblings that have not started.
    let gap = fork_start(&root, 0, 1)["start"].as_f64().unwrap() - slowest;
    assert!(gap < 9.0, "round 2 started {gap:.1}s after round 1");
    fs::remove_dir_all(&root).ok();
}

#[test]
fn fork_branches_share_a_seed_when_run_one_at_a_time_and_a_last_round_can_be_short() {
    let root = make_temp_dir("fork-serial");
    let script = r#"{
        "0": [{"cycles": 600}, {"cycles": 550}],
        "1": [{"cycles": 800}, {"cycles": 400}],
        "2": [{"cycles": 900}]
    }"#;
    let (repo, out) = run_fork_arm(
        &root,
        script,
        &["--fork", "3", "--no-hint", "--workers", "1", "--legs", "5"],
    );
    assert_run_ok(&out);
    for slot in 0..3 {
        assert_eq!(fork_start(&root, slot, 0)["seed"], 1000);
    }
    for slot in 1..3 {
        let start = fork_start(&root, slot, 0)["start"].as_f64().unwrap();
        assert!(start > fork_end(&root, slot - 1, 0), "one at a time");
    }
    assert_eq!(fork_start(&root, 0, 1)["seed"], 600);
    assert_eq!(fork_start(&root, 1, 1)["seed"], 600);
    assert!(!root.join("dump/start-2-1").exists());
    assert_eq!(read_status_json(&repo)["incumbent_score"], 400.0);

    // A resumed run keeps the rule and the round count.
    let (_, out) = run_fork_arm(&root, script, &["--workers", "1", "--legs", "3"]);
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    let rounds: Vec<_> = legs
        .iter()
        .map(|leg| leg["fork_round"].as_u64().unwrap())
        .collect();
    assert_eq!(rounds, [1, 1, 1, 2, 2, 3, 3, 3]);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn fork_round_falls_back_to_the_next_branch_when_the_best_is_refused() {
    let root = make_temp_dir("fork-refused");
    let script = r#"{"0": [{"cycles": 300}], "1": [{"cycles": 500}]}"#;
    let (repo, out) = run_fork_arm(
        &root,
        script,
        &[
            "--no-hint",
            "--fork",
            "2",
            "--legs",
            "2",
            "--rules-cmd",
            "! grep -q 'return 300' solver.py",
        ],
    );
    assert_run_ok(&out);
    assert_eq!(read_status_json(&repo)["incumbent_score"], 500.0);
    let (_, legs) = read_history(&repo);
    assert_eq!(legs[0]["leg_best_score"], 300.0);
    assert_eq!(legs[0]["rules_rejected"], true);
    assert_eq!(legs[1]["improved_incumbent"], true);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn fork_round_retries_a_crashed_branch_from_the_same_seed() {
    let root = make_temp_dir("fork-crash");
    // The crashed start counts as turn 0 of slot 1, so its retry reads the second step.
    let script = r#"{"0": [{"cycles": 700}], "1": [{"crash": true}, {"cycles": 600}]}"#;
    let (repo, out) = run_fork_arm(
        &root,
        script,
        &["--fork", "2", "--no-hint", "--workers", "1", "--legs", "2"],
    );
    assert_run_ok(&out);
    assert_eq!(fork_start(&root, 1, 1)["seed"], 1000);
    assert_eq!(read_status_json(&repo)["incumbent_score"], 600.0);
    assert_eq!(read_history(&repo).1.len(), 2);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn fork_rounds_stop_when_a_budget_runs_out() {
    let root = make_temp_dir("fork-budget");
    // $4 in total: four branches at $0.50 per round, so the run ends without a leg limit.
    let step = r#"[{"cost": 0.5}, {"cost": 0.5}, {"cost": 0.5}, {"cost": 0.5}, {"cost": 0.5}]"#;
    let script = format!(r#"{{"0": {step}, "1": {step}, "2": {step}, "3": {step}}}"#);
    let (repo, out) = run_fork_arm(
        &root.join("usd"),
        &script,
        &[
            "--fork",
            "4",
            "--no-hint",
            "--budget-usd",
            "4",
            "--leg-usd",
            "2",
        ],
    );
    assert_run_ok(&out);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("fork round 1 · 4 branch(es)"), "{stderr}");
    assert!(stderr.contains("cap = $1.00"), "equal shares: {stderr}");
    let spent = read_json_file(&repo.join(".nanoflush/state.json"))["total_spent_usd"]
        .as_str()
        .unwrap()
        .parse::<f64>()
        .unwrap();
    assert!((3.5..=4.0).contains(&spent), "spent {spent}");

    // Ten evaluations: each branch sets one aside for its verification read.
    let step = r#"[{"cycles": 900}, {"cycles": 800}, {"cycles": 700}, {"cycles": 600}]"#;
    let script = format!(r#"{{"0": {step}, "1": {step}, "2": {step}, "3": {step}}}"#);
    let (repo, out) = run_fork_arm(
        &root.join("evals"),
        &script,
        &[
            "--no-hint",
            "--fork",
            "4",
            "--legs",
            "40",
            "--eval-budget",
            "10",
            "--evals-per-leg",
            "1",
        ],
    );
    assert_run_ok(&out);
    let used = read_json_file(&repo.join(".nanoflush/state.json"))["evals_used"]
        .as_u64()
        .unwrap();
    assert!((9..=10).contains(&used), "used {used}");
    fs::remove_dir_all(&root).ok();
}

#[test]
fn fork_flag_refuses_bad_values_without_recording_them() {
    let root = make_temp_dir("fork-flags");
    for (extra, message) in [
        (&["--fork", "1"][..], "--fork must be at least 2"),
        (
            &["--fork", "2", "--fork-solo", "0"][..],
            "--fork-solo must be at least 1",
        ),
        (&["--fork-solo", "2"][..], "--fork-solo requires --fork K"),
        (
            &["--fork", "2", "--swarm-mode", "isolated"][..],
            "--fork needs --swarm-mode greedy",
        ),
    ] {
        let (repo, out) = run_fork_arm(&root, "{}", extra);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(message), "{stderr}");
        let state = read_json_file(&repo.join(".nanoflush/state.json"));
        assert!(state.get("fork_settings").is_none(), "{state}");
    }
    fs::remove_dir_all(&root).ok();
}

/// `(fork_round, fork_solo)` of every recorded leg.
fn fork_phases(legs: &[Value]) -> Vec<(u64, bool)> {
    legs.iter()
        .map(|leg| {
            (
                leg["fork_round"].as_u64().unwrap(),
                leg["fork_solo"].as_bool().unwrap_or(false),
            )
        })
        .collect()
}

#[test]
fn fork_solo_runs_one_worker_between_rounds_and_a_resume_keeps_its_place() {
    let root = make_temp_dir("fork-solo-order");
    // Slot 0 runs a branch, the solo session, then its branch of round 2.
    let script = r#"{
        "0": [{"cycles": 900}, {"cycles": 600}, {"cycles": 590}, {"cycles": 300}],
        "1": [{"delay": 0.5, "cycles": 800}, {"cycles": 500}]
    }"#;
    let (repo, out) = run_fork_arm(
        &root,
        script,
        &[
            "--no-hint",
            "--fork",
            "2",
            "--fork-solo",
            "3",
            "--legs",
            "2",
        ],
    );
    assert_run_ok(&out);
    assert_eq!(read_status_json(&repo)["incumbent_score"], 800.0);

    // The run stopped after round 1: the solo session is what comes next.
    let (_, out) = run_fork_arm(&root, script, &["--legs", "4"]);
    assert_run_ok(&out);
    let solo = fork_start(&root, 0, 1);
    assert_eq!(solo["seed"], 800, "the leader continues the best branch");
    assert!(solo["start"].as_f64().unwrap() > fork_end(&root, 1, 0));
    for (slot, turn) in [(0, 2), (1, 1)] {
        let branch = fork_start(&root, slot, turn);
        assert_eq!(branch["seed"], 600, "round 2 forks from the solo result");
        assert!(branch["start"].as_f64().unwrap() > fork_end(&root, 0, 1));
    }
    assert_eq!(fork_start(&root, 0, 3)["seed"], 500);
    let (_, legs) = read_history(&repo);
    assert_eq!(
        fork_phases(&legs),
        [
            (1, false),
            (1, false),
            (1, true),
            (2, false),
            (2, false),
            (2, true)
        ]
    );
    assert_eq!(read_status_json(&repo)["incumbent_score"], 300.0);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn fork_solo_is_one_continuous_session_with_multiplied_limits() {
    let root = make_temp_dir("fork-solo-limits");
    // One evaluation per turn, so a session is resumed until its evaluations are used up.
    let script = r#"{
        "0": [{"cycles": 900}, {"cycles": 890}, {"cycles": 700}, {"cycles": 690}, {"cycles": 680},
              {"cycles": 670}, {"cycles": 660}, {"cycles": 650}, {"cycles": 640}, {"cycles": 630}],
        "1": [{"cycles": 950}, {"cycles": 940}]
    }"#;
    let (repo, out) = run_fork_arm(
        &root,
        script,
        &[
            "--no-hint",
            "--fork",
            "2",
            "--fork-solo",
            "3",
            "--evals-per-leg",
            "2",
            "--legs",
            "3",
        ],
    );
    assert_run_ok(&out);
    let (_, legs) = read_history(&repo);
    let evals: Vec<_> = legs
        .iter()
        .map(|leg| leg["worker_evals"].as_u64().unwrap())
        .collect();
    assert_eq!(evals, [2, 2, 6]);
    assert_eq!(legs[2]["fork_solo"], true);
    let resumed: Vec<_> = (2..8)
        .map(|turn| fork_start(&root, 0, turn)["resumed"].as_bool().unwrap())
        .collect();
    assert_eq!(resumed, [false, true, true, true, true, true]);
    assert_eq!(read_status_json(&repo)["incumbent_score"], 650.0);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn fork_solo_keeps_its_share_of_the_dollar_budget() {
    let root = make_temp_dir("fork-solo-usd");
    let step = r#"[{"cost": 0.5}, {"cost": 0.5}, {"cost": 0.5}, {"cost": 0.5}, {"cost": 0.5}]"#;
    let script = format!(r#"{{"0": {step}, "1": {step}}}"#);
    // $4 over two branches and a solo session worth two: $1 per share, then $2 for the leader.
    let (repo, out) = run_fork_arm(
        &root,
        &script,
        &[
            "--no-hint",
            "--fork",
            "2",
            "--fork-solo",
            "2",
            "--budget-usd",
            "4",
            "--leg-usd",
            "1",
        ],
    );
    assert_run_ok(&out);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let caps: Vec<_> = stderr
        .lines()
        .filter_map(|line| line.split_once("cap = ").map(|(_, cap)| cap))
        .take(3)
        .collect();
    assert_eq!(caps, ["$1.00", "$1.00", "$2.00"], "{stderr}");
    let (_, legs) = read_history(&repo);
    assert!(fork_phases(&legs).starts_with(&[(1, false), (1, false), (1, true), (2, false)]));
    let spent: f64 = read_json_file(&repo.join(".nanoflush/state.json"))["total_spent_usd"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((3.5..=4.0).contains(&spent), "spent {spent}\n{stderr}");
    fs::remove_dir_all(&root).ok();
}

/// Follows the real client: a session belongs to one workspace path, and a turn that was killed
/// is finished on stderr before the new prompt.
const LINEAGE_MOCK: &str = r#"#!/usr/bin/env python3
import json, os, pathlib, re, subprocess, sys, time
args = sys.argv[1:]
work = args[args.index("-C") + 1]
os.chdir(work)
prompt = sys.stdin.read()
dump = pathlib.Path(os.environ["NANOFLUSH_TEST_DUMP"])
n = len(list(dump.glob("leg-*")))
def emit(kind, payload, out=sys.stdout):
    print(json.dumps({"protocol_version": 1, "request_id": "r", "seq": 1, "type": kind, "payload": payload}), file=out, flush=True)
def call(cost, out=sys.stdout):
    emit("model.call.completed", {"call_index": 1, "model": "claude-opus-5-5", "usage": {"input_tokens": 500, "output_tokens": 50, "cost": cost}}, out)
sessions = pathlib.Path(os.environ["NANOCODE_HOME"]) / "sessions"
sessions.mkdir(exist_ok=True)
resumed = "--resume" in args
sid = args[args.index("--resume") + 1] if resumed else f"s{n}"
log = sessions / f"{sid}.json"
if resumed:
    session = json.loads(log.read_text())
    if session["workspace"] != work:
        sys.exit("an active agent session cannot change workspace")
else:
    session = {"workspace": work, "history": [], "pending": False}
seed = int(re.search(r"return (\d+)\s*$", open("solver.py").read()).group(1))
(dump / f"leg-{n:02}").write_text(json.dumps({"resumed": resumed, "history": session["history"], "seed": seed, "prompt": prompt,
    "scratch": sorted(p.name for p in pathlib.Path(".").glob("note-*")), "sessions": len(list(sessions.iterdir())) }))
if session["pending"]:
    call(0.10, sys.stderr)
    emit("run.completed", {"status": "completed", "cost_usd": 0.10}, sys.stderr)
    time.sleep(0.3)
session["history"].append(n)
session["pending"] = True
log.write_text(json.dumps(session))
pathlib.Path(f"note-{n}").write_text("scratch")
emit("input.accepted", {"session_id": sid, "turn_id": "t", "item_id": "i", "kind": "prompt"})
call(0.25)
cycles = json.loads(os.environ["NANOFLUSH_TEST_SCRIPT"])[n]
open("solver.py", "w").write(f"def answer():\n    return 42\n\ndef cycles():\n    return {cycles}\n")
subprocess.run(["nanoclimb-eval"], capture_output=True)
time.sleep(60)
"#;

fn run_lineage_arm(root: &Path, script: &str, extra: &[&str]) -> (PathBuf, std::process::Output) {
    fs::create_dir_all(root.join("dump")).expect("create lineage dump");
    let repo = root.join("repo");
    if !repo.is_dir() {
        stage_sample_repo(root);
    }
    let mock = root.join("mock_lineage.py");
    write_executable(&mock, LINEAGE_MOCK);
    let out = Command::new(env!("CARGO_BIN_EXE_nanoflush"))
        .env("NANOFLUSH_TEST_SCRIPT", script)
        .env("NANOFLUSH_TEST_DUMP", root.join("dump"))
        .args([
            "--cd",
            repo.to_str().unwrap(),
            "--nc",
            mock.to_str().unwrap(),
        ])
        .args(["--keep", "solver.py", "--eval", SAMPLE_EVAL, "--min"])
        .args(["--unit", "cycles", "--no-hint", "--evals-per-leg", "1"])
        .args(extra)
        .arg("Minimize cycles")
        .output()
        .expect("run lineage arm");
    (repo, out)
}

#[test]
fn fork_keep_context_continues_the_winners_session_and_counts_interrupted_turns() {
    let root = make_temp_dir("fork-keep-context");
    let rules = ["--fork", "2", "--fork-solo", "1", "--fork-keep-context"];
    // Leg 1 wins round 1. The solo leg makes things worse but stays the leader. Leg 3 wins round 2.
    let script = "[800, 700, 900, 600, 650, 500]";
    let (_, out) = run_lineage_arm(&root, script, &[&rules[..], &["--legs", "3"]].concat());
    assert_run_ok(&out);
    // The second half is a resumed run: the leader's session outlives the process.
    let (repo, out) = run_lineage_arm(&root, script, &[&rules[..], &["--legs", "3"]].concat());
    assert_run_ok(&out);

    let leg = |n: u32| read_json_file(&root.join(format!("dump/leg-{n:02}")));
    let expected = [
        (serde_json::json!([]), 1000),
        (serde_json::json!([]), 1000),
        (serde_json::json!([1]), 700),
        (serde_json::json!([1, 2]), 900),
        (serde_json::json!([1, 2]), 900),
        (serde_json::json!([1, 2, 3]), 600),
    ];
    for (n, (history, seed)) in (0..).zip(&expected) {
        let seen = leg(n);
        assert_eq!(&seen["history"], history, "leg {n} conversation");
        assert_eq!(seen["seed"], *seed, "leg {n} files match its conversation");
        assert_eq!(seen["resumed"], n >= 2);
        let scratch: Vec<_> = history
            .as_array()
            .unwrap()
            .iter()
            .map(|turn| format!("note-{turn}"))
            .collect();
        assert_eq!(seen["scratch"], serde_json::json!(scratch));
        let prompt = seen["prompt"].as_str().unwrap();
        assert_eq!(prompt.contains("still active"), n >= 2, "{prompt}");
        assert!(prompt.contains("this session ends after 1 evaluations"));
    }
    let (_, legs) = read_history(&repo);
    for (n, record) in legs.iter().enumerate() {
        assert_eq!(
            record["fork_kept_context"].as_bool().unwrap_or(false),
            n >= 2
        );
        // 0.25 for its own call, plus 0.10 for the turn the kill had interrupted.
        let spent: f64 = record["spent_usd"].as_str().unwrap().parse().unwrap();
        let expected = if n >= 2 { 0.35 } else { 0.25 };
        assert!((spent - expected).abs() < 1e-9, "leg {n} spent {spent}");
    }
    assert_eq!(read_status_json(&repo)["incumbent_score"], 500.0);
    let scratch = repo.join(".nanoflush/scratch");
    let left: Vec<_> = fs::read_dir(scratch)
        .map(|dir| dir.flatten().map(|item| item.file_name()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "left behind: {left:?}");
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_round_without_a_winner_keeps_the_leaders_session() {
    let root = make_temp_dir("fork-keep-no-winner");
    let (_, out) = run_lineage_arm(
        &root,
        "[700, 800, 900, 950, 600]",
        &["--fork", "2", "--fork-keep-context", "--legs", "5"],
    );
    assert_run_ok(&out);
    let history =
        |n: u32| read_json_file(&root.join(format!("dump/leg-{n:02}")))["history"].clone();
    for n in 2..5 {
        assert_eq!(history(n), serde_json::json!([0]), "leg {n}");
    }
    fs::remove_dir_all(&root).ok();
}

#[test]
fn fork_keep_context_refuses_what_it_cannot_do() {
    let root = make_temp_dir("fork-keep-refused");
    for (extra, reason) in [
        (&["--fork-keep-context"][..], "requires --fork K"),
        (
            &["--fork-keep-context", "--fork", "2", "--workers", "2"],
            "one branch at a time",
        ),
        (
            &["--fork-keep-context", "--fork", "2", "--rc2"],
            "cannot be combined with --rc2",
        ),
    ] {
        let (_, out) = run_lineage_arm(&root, "[]", extra);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(reason), "{stderr}");
    }
    assert!(fs::read_dir(root.join("dump")).unwrap().next().is_none());
    fs::remove_dir_all(&root).ok();
}
