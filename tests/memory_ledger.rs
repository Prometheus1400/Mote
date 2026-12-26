use mlua::{Lua, Table};

const LEDGER: &str = include_str!("../bundled/memory/ledger.lua");

fn ledger() -> (Lua, Table) {
    let lua = Lua::new();
    let module: Table = lua.load(LEDGER).eval().expect("load ledger");
    (lua, module)
}

#[test]
fn l01_l02_meter_accounts_for_overhead_reclamation_and_zero_allowance() {
    let (lua, module) = ledger();
    let meter: mlua::Function = module.get("meter").unwrap();
    let (ctx, cost, latest, pair, reclaimed, fresh): (Table, i64, Table, i64, i64, bool) = lua.load("return {remaining_tokens=178000,model={limits={window=200000,reserve=20000,framing=500}}},98000,{input=80000},100000,0,true").eval().unwrap();
    let result: Table = meter
        .call((ctx, cost, latest, pair, reclaimed, fresh))
        .unwrap();
    assert_eq!(result.get::<i64>("estimate").unwrap(), 100000);
    assert_eq!(result.get::<i64>("used").unwrap(), 80000);
    assert_eq!(result.get::<String>("source").unwrap(), "usage");
    let (ctx, latest): (Table, Table) = lua.load("return {remaining_tokens=178000,model={limits={window=200000,reserve=20000,framing=500}}},{input=160000}").eval().unwrap();
    let result: Table = meter
        .call((ctx, 98000i64, latest, 100000i64, 40000i64, false))
        .unwrap();
    assert_eq!(result.get::<i64>("used").unwrap(), 120000);
    assert_eq!(result.get::<String>("source").unwrap(), "estimate");
    let ctx: Table = lua.load("return {remaining_tokens=178000}").eval().unwrap();
    let result: Table = meter
        .call((
            ctx,
            98000i64,
            lua.create_table().unwrap(),
            100000i64,
            0i64,
            false,
        ))
        .unwrap();
    assert_eq!(result.get::<i64>("estimate").unwrap(), 98000);
    assert!(result.get::<bool>("fallback").unwrap());
    let ctx: Table = lua
        .load("return {remaining_tokens=0,model={limits={window=200000,reserve=20000,framing=0}}}")
        .eval()
        .unwrap();
    let result: Table = meter
        .call((
            ctx,
            98000i64,
            lua.create_table().unwrap(),
            mlua::Value::Nil,
            0i64,
            false,
        ))
        .unwrap();
    assert_eq!(result.get::<i64>("allowance").unwrap(), 0);
}

#[test]
fn l03_fold_attribution_and_cached_inclusive_totals() {
    let (lua, module) = ledger();
    let report_fn: mlua::Function = module.get("report").unwrap();
    let samples: Table = lua.load("return {{pos=1,route='r',input=10000,cached=8000,output=100},{pos=3,route='r',input=12000,cached=6000,output=200},{pos=4,route='r',input=12000,cached=10800,output=300}}").eval().unwrap();
    let folds: Table = lua
        .load("return {{pos=2,first=1,last=2,prefix=9000,source=10000,summary=1000,saved=9000}}")
        .eval()
        .unwrap();
    let report: Table = report_fn.call((samples, folds)).unwrap();
    assert_eq!(report.get::<i64>("input").unwrap(), 34000);
    assert_eq!(report.get::<i64>("cached").unwrap(), 24800);
    assert_eq!(report.get::<i64>("output").unwrap(), 600);
    assert_eq!(report.get::<i64>("new").unwrap(), 2000);
    assert_eq!(report.get::<i64>("repay").unwrap(), 1000);
    assert_eq!(report.get::<i64>("unknown").unwrap(), 6200);
    let rows: Table = report.get("rows").unwrap();
    let third: Table = rows.get(2).unwrap();
    assert_eq!(third.get::<i64>("repay").unwrap(), 1000);
    let fold: Table = report.get::<Table>("folds").unwrap().get(1).unwrap();
    assert_eq!(fold.get::<i64>("first").unwrap(), 1);
    assert_eq!(fold.get::<i64>("last").unwrap(), 2);
}

#[test]
fn l04_replay_unknowns_duplicates_and_route_boundaries_are_explicit() {
    let (lua, module) = ledger();
    let report_fn: mlua::Function = module.get("report").unwrap();
    let samples: Table = lua.load("return {{pos=1,route='a',input=100,cached=20,output=1},{pos=1,route='a',input=100,cached=20,output=1},{pos=2,route='a',input=90,cached=101,output=2},{pos=3,route='b',input=50,cached=0,output=3}}").eval().unwrap();
    let folds: Table = lua
        .load("return {{pos=1,source=10,summary=20}}")
        .eval()
        .unwrap();
    let report: Table = report_fn.call((samples, folds)).unwrap();
    assert!(report.get::<bool>("partial").unwrap());
    assert_eq!(report.get::<i64>("input").unwrap(), 150);
    assert_eq!(
        report.get::<Option<f64>>("hit_pct").unwrap(),
        Some(20.0 / 150.0 * 100.0)
    );
    let fold: Table = report.get::<Table>("folds").unwrap().get(1).unwrap();
    assert_eq!(
        fold.get::<Option<i64>>("last").unwrap(),
        None,
        "unknown span end must remain nil"
    );
}

#[test]
fn l05_economics_and_zero_input_rate() {
    let (lua, module) = ledger();
    let report_fn: mlua::Function = module.get("report").unwrap();
    let samples: Table = lua.load("return {{pos=1,route='r',input=10000,cached=8000,output=0},{pos=3,route='r',input=12000,cached=6000,output=0},{pos=4,route='r',input=12000,cached=10800,output=0},{pos=5,route='r',input=12000,cached=6000,output=0},{pos=6,route='r',input=12000,cached=6000,output=0},{pos=7,route='r',input=12000,cached=6000,output=0}}").eval().unwrap();
    let folds: Table = lua.load("return {{pos=2,route='r',prefix=9000,source=10000,summary=1000,saved=9000},{pos=6,route='r',prefix=7000,source=10000,summary=1000,saved=9000}}").eval().unwrap();
    let report: Table = report_fn.call((samples, folds)).unwrap();
    assert_eq!(
        report.get::<Option<f64>>("hit_pct").unwrap(),
        Some(42800.0 / 70000.0 * 100.0)
    );
    let fold: Table = report.get::<Table>("folds").unwrap().get(1).unwrap();
    let attributed = fold.get::<i64>("repay").unwrap() as f64;
    let expected = (0.9 * attributed + 4000.0 - 1000.0).max(0.0) / 900.0;
    assert!((fold.get::<f64>("break_even").unwrap() - expected).abs() < 1e-9);
    assert!(fold.get::<bool>("paid_back").unwrap());
    assert!(!fold.get::<bool>("cadence_ok").unwrap());
}

#[test]
fn overlapping_folds_keep_independent_rows_and_charge_only_earliest_owner() {
    let (lua, module) = ledger();
    let report_fn: mlua::Function = module.get("report").unwrap();
    let samples: Table = lua.load("return {{pos=1,route='r',input=10000,cached=8000,output=1},{pos=4,route='r',input=12000,cached=6000,output=1},{pos=5,route='r',input=12000,cached=6000,output=1}}").eval().unwrap();
    let folds: Table = lua.load("return {{pos=2,prefix=7000,source=10000,summary=1000},{pos=3,prefix=9000,source=8000,summary=1000},{pos=6,prefix=nil,source=5000,summary=1000}}").eval().unwrap();
    let report: Table = report_fn.call((samples, folds)).unwrap();
    let rows: Table = report.get("rows").unwrap();
    assert_eq!(
        rows.get::<Table>(2)
            .unwrap()
            .get::<i64>("fold_pos")
            .unwrap(),
        2
    );
    assert_eq!(
        rows.get::<Table>(3)
            .unwrap()
            .get::<i64>("fold_pos")
            .unwrap(),
        2
    );
    let folds: Table = report.get("folds").unwrap();
    assert!(folds.get::<Table>(1).unwrap().get::<i64>("repay").unwrap() > 0);
    assert_eq!(
        folds.get::<Table>(2).unwrap().get::<i64>("repay").unwrap(),
        0
    );
    assert_eq!(
        folds
            .get::<Table>(3)
            .unwrap()
            .get::<String>("attribution")
            .unwrap(),
        "deferred"
    );
    assert!(matches!(
        folds
            .get::<Table>(3)
            .unwrap()
            .get::<mlua::Value>("break_even")
            .unwrap(),
        mlua::Value::Nil
    ));
}

#[test]
fn route_switch_and_warm_or_four_cold_claim_retirement_do_not_invent_costs() {
    let (lua, module) = ledger();
    let report_fn: mlua::Function = module.get("report").unwrap();
    let samples: Table = lua.load("return {{pos=1,route='a',input=10000,cached=5000,output=1},{pos=3,route='b',input=12000,cached=6000,output=1},{pos=4,route='b',input=12000,cached=6000,output=1},{pos=5,route='b',input=12000,cached=6000,output=1},{pos=6,route='b',input=12000,cached=6000,output=1},{pos=7,route='b',input=12000,cached=6000,output=1}}").eval().unwrap();
    let folds: Table = lua
        .load("return {{pos=2,prefix=7000,source=10000,summary=1000}}")
        .eval()
        .unwrap();
    let report: Table = report_fn.call((samples, folds)).unwrap();
    let fold: Table = report.get::<Table>("folds").unwrap().get(1).unwrap();
    assert_eq!(fold.get::<i64>("repay").unwrap(), 0);
    assert!(matches!(
        fold.get::<mlua::Value>("break_even").unwrap(),
        mlua::Value::Nil
    ));

    let warm: Table = lua.load("return {{pos=1,route='r',input=10000,cached=5000,output=1},{pos=3,route='r',input=10000,cached=9000,output=1},{pos=4,route='r',input=12000,cached=6000,output=1}}").eval().unwrap();
    let folds: Table = lua
        .load("return {{pos=2,prefix=7000,source=10000,summary=1000}}")
        .eval()
        .unwrap();
    let report: Table = report_fn.call((warm, folds.clone())).unwrap();
    assert_eq!(report.get::<i64>("repay").unwrap(), 1000);
    let warm_rows: Table = report.get("rows").unwrap();
    assert!(matches!(
        warm_rows
            .get::<Table>(3)
            .unwrap()
            .get::<mlua::Value>("fold_pos")
            .unwrap(),
        mlua::Value::Nil
    ));

    let cold: Table = lua.load("return {{pos=1,route='r',input=10000,cached=5000,output=1},{pos=3,route='r',input=11000,cached=5000,output=1},{pos=4,route='r',input=12000,cached=5000,output=1},{pos=5,route='r',input=13000,cached=5000,output=1},{pos=6,route='r',input=14000,cached=5000,output=1},{pos=7,route='r',input=15000,cached=5000,output=1}}").eval().unwrap();
    let report: Table = report_fn.call((cold, folds)).unwrap();
    let rows: Table = report.get("rows").unwrap();
    assert_eq!(
        rows.get::<Table>(5)
            .unwrap()
            .get::<i64>("fold_pos")
            .unwrap(),
        2
    );
    assert!(matches!(
        rows.get::<Table>(6)
            .unwrap()
            .get::<mlua::Value>("fold_pos")
            .unwrap(),
        mlua::Value::Nil
    ));
}

#[test]
fn warm_claim_is_allowed_once_then_retires_all_open_route_claims() {
    let (lua, module) = ledger();
    let report_fn: mlua::Function = module.get("report").unwrap();
    let samples: Table = lua.load("return {{pos=1,route='r',input=10000,cached=5000,output=1},{pos=4,route='r',input=10000,cached=9000,output=1},{pos=5,route='r',input=12000,cached=6000,output=1}}").eval().unwrap();
    let folds: Table = lua.load("return {{pos=2,route='r',prefix=7000,source=10000,summary=1000},{pos=3,route='r',prefix=8000,source=9000,summary=1000}}").eval().unwrap();
    let report: Table = report_fn.call((samples, folds)).unwrap();
    let rows: Table = report.get("rows").unwrap();
    let warm: Table = rows.get(2).unwrap();
    assert_eq!(
        warm.get::<i64>("repay").unwrap(),
        1000,
        "first warm sample may claim repayment"
    );
    assert_eq!(
        warm.get::<i64>("fold_pos").unwrap(),
        2,
        "earliest prefix owns warm sample"
    );
    let after: Table = rows.get(3).unwrap();
    assert!(
        matches!(
            after.get::<mlua::Value>("fold_pos").unwrap(),
            mlua::Value::Nil
        ),
        "warm sample must retire every open route claim"
    );
    let folds: Table = report.get("folds").unwrap();
    assert_eq!(
        folds.get::<Table>(2).unwrap().get::<i64>("repay").unwrap(),
        0
    );

    for (cached, should_retire) in [(8499, false), (8500, true)] {
        let boundary_samples: Table = lua.load(format!("return {{{{pos=1,route='r',input=10000,cached=5000,output=1}},{{pos=3,route='r',input=10000,cached={cached},output=1}},{{pos=4,route='r',input=10000,cached=0,output=1}}}}" )).eval().unwrap();
        let boundary_folds: Table = lua
            .load("return {{pos=2,route='r',prefix=7000,source=10000,summary=1000}}")
            .eval()
            .unwrap();
        let report: Table = report_fn.call((boundary_samples, boundary_folds)).unwrap();
        let rows: Table = report.get("rows").unwrap();
        let after: Table = rows.get(3).unwrap();
        assert_eq!(
            after.get::<Option<i64>>("fold_pos").unwrap(),
            if should_retire { None } else { Some(2) },
            "85% retirement boundary cached={cached}"
        );
    }
}

#[test]
fn cadence_uses_measured_comparable_requests_and_stays_unknown_without_next_fold() {
    let (lua, module) = ledger();
    let report_fn: mlua::Function = module.get("report").unwrap();
    let samples: Table = lua.load("return {{pos=1,route='r',input=10000,cached=5000,output=1},{pos=3,route='r',input=12000,cached=6000,output=1},{pos=4,route='r',input=12000,cached=6000,output=1},{pos=5,route='r',input=12000,cached=6000,output=1},{pos=6,route='r',input=12000,cached=6000,output=1}}").eval().unwrap();
    let folds: Table = lua.load("return {{pos=2,route='r',prefix=9000,source=10000,summary=1000},{pos=5,route='r',prefix=7000,source=10000,summary=1000}}").eval().unwrap();
    let report: Table = report_fn.call((samples, folds)).unwrap();
    let first: Table = report.get::<Table>("folds").unwrap().get(1).unwrap();
    assert!(
        !first.get::<bool>("cadence_ok").unwrap(),
        "two measured requests cannot repay a 4.33-turn fold"
    );
    let second: Table = report.get::<Table>("folds").unwrap().get(2).unwrap();
    assert!(matches!(
        second.get::<mlua::Value>("cadence_ok").unwrap(),
        mlua::Value::Nil
    ));
}

#[test]
fn decimal_break_even_drives_paid_back_and_cadence_without_rounding() {
    let (lua, module) = ledger();
    let report_fn: mlua::Function = module.get("report").unwrap();
    let samples: Table = lua.load("return {{pos=1,route='r',input=10000,cached=8000,output=1},{pos=3,route='r',input=12000,cached=6000,output=1},{pos=4,route='r',input=12000,cached=10800,output=1},{pos=5,route='r',input=12000,cached=6000,output=1},{pos=6,route='r',input=12000,cached=6000,output=1},{pos=7,route='r',input=12000,cached=6000,output=1}}").eval().unwrap();
    let folds: Table = lua.load("return {{pos=2,route='r',prefix=9000,source=10000,summary=1000},{pos=6,route='r',prefix=7000,source=10000,summary=1000}}").eval().unwrap();
    let report: Table = report_fn.call((samples.clone(), folds)).unwrap();
    let first: Table = report.get::<Table>("folds").unwrap().get(1).unwrap();
    let be = first.get::<f64>("break_even").unwrap();
    assert!(
        (be - (13.0 / 3.0)).abs() < 1e-9,
        "break-even was rounded or altered: {be}"
    );
    assert!(
        first.get::<bool>("paid_back").unwrap(),
        "five comparable requests should cover 4.33 turns"
    );
    assert!(
        !first.get::<bool>("cadence_ok").unwrap(),
        "three-request interval is shorter than 4.33 turns"
    );

    let enough_interval: Table = lua.load("return {{pos=2,route='r',prefix=9000,source=10000,summary=1000},{pos=8,route='r',prefix=7000,source=10000,summary=1000}}").eval().unwrap();
    let report: Table = report_fn.call((samples, enough_interval)).unwrap();
    let first: Table = report.get::<Table>("folds").unwrap().get(1).unwrap();
    assert!(
        first.get::<bool>("cadence_ok").unwrap(),
        "five-request interval should cover 4.33 turns"
    );

    let shorter: Table = lua.load("return {{pos=1,route='r',input=10000,cached=8000,output=1},{pos=3,route='r',input=12000,cached=6000,output=1},{pos=4,route='r',input=12000,cached=10800,output=1},{pos=5,route='r',input=12000,cached=6000,output=1},{pos=6,route='r',input=12000,cached=6000,output=1}}").eval().unwrap();
    let report: Table = report_fn
        .call((
            shorter,
            lua.load("return {{pos=2,route='r',prefix=9000,source=10000,summary=1000}}")
                .eval::<Table>()
                .unwrap(),
        ))
        .unwrap();
    let first: Table = report.get::<Table>("folds").unwrap().get(1).unwrap();
    assert!(
        !first.get::<bool>("paid_back").unwrap(),
        "four requests should not cover 4.33 turns"
    );
}
