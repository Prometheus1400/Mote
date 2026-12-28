use mlua::{Function, Lua, Table};
use mote::{
    contracts::{Entry, Limits, Message, Outcome, Reply, Request, Status},
    providers::{
        ConnectionKind, ProviderDecoder, ResolvedModel,
        openai::OpenAiDecoder,
        opencode_go::{CONNECTION_ID as OPENCODE_CONNECTION, OpenCodeGoDecoder},
        shared_crate::to_genai_chat_request,
    },
};
use serde_json::Value;

const MANAGER: &str = include_str!("../plugins/memory/manager.lua");
const PROJECTION: &str = include_str!("../plugins/memory/projection.lua");
const POLICY: &str = include_str!("../plugins/memory/policy.lua");
const LEDGER: &str = include_str!("../plugins/memory/ledger.lua");

fn resolved(provider: &str, connection_id: &str, model_id: &str) -> ResolvedModel {
    ResolvedModel {
        alias: "wire-test".into(),
        effort_support: mote::effort::EffortSupport::Unknown,
        model_id: model_id.into(),
        connection_id: connection_id.into(),
        kind: ConnectionKind::ApiKey,
        provider: provider.into(),
        limits: Limits {
            window: 100_000,
            reserve: 1_000,
            framing: 100,
        },
    }
}

fn request(input: Vec<Message>) -> Request {
    Request {
        web_search: false,
        effort: Default::default(),
        model: "test-model".into(),
        connection: "test".into(),
        input,
        tools: vec![],
    }
}

struct ManagerFixture {
    lua: Lua,
    select: Function,
    control: Table,
    model_calls: Table,
}

impl ManagerFixture {
    fn new(count: usize) -> Self {
        Self::with_muted(count, false)
    }

    fn with_muted(count: usize, muted: bool) -> Self {
        Self::with_usage(count, muted, 150)
    }

    fn with_usage(count: usize, muted: bool, usage_input: i64) -> Self {
        let lua = Lua::new();
        for (key, value) in [
            ("manager_source", MANAGER),
            ("projection_source", PROJECTION),
            ("policy_source", POLICY),
            ("ledger_source", LEDGER),
        ] {
            lua.globals().set(key, value).unwrap();
        }
        lua.globals().set("record_count", count).unwrap();
        lua.globals().set("muted_fixture", muted).unwrap();
        lua.globals().set("usage_input", usage_input).unwrap();
        lua.load(r#"
            local records, edges = {}, {[0]=true}
            for pos=1,record_count do
                local entry = pos == record_count-2 and {kind='user',text='latest user'}
                    or (pos == record_count-1 and {kind='assistant',reply={text='',metadata={connection='test-connection',model='test-model'},usage={input_tokens=usage_input,cached_tokens=20,output_tokens=10},calls={{id='call_tail',name='lookup',args='{"city":"Paris"}'}}}}
                    or (pos == record_count and {kind='tool',outcome={id='call_tail',status='succeeded',content='sunny in Paris'}}
                    or (pos % 2 == 0 and {kind='assistant',reply={text='assistant evidence',calls={},metadata={connection='test-connection',model='test-model'},usage={input_tokens=usage_input,cached_tokens=20,output_tokens=10}}}
                    or {kind='tool',outcome={id='tool-'..pos,status='succeeded',content='tool evidence'}})))
                records[pos]={pos=pos,entry=entry}; edges[pos]=true
            end
            control_fixture={records=records,edges=edges,candidates={spans={{first=1,last=2,tier=2,tokens=26000,chars=5000,ids={}}},protected={},pending={0,26000,0},counts={0,1,0}}}
            model_calls_fixture={count=0}
            if muted_fixture then
                local pos=#records+1
                local payload={policy_version=1,through=pos-1,route='test-connection'..string.char(0)..'test-model',state={by_tier={},ignored=5,muted_at=os.time()*1000,base=150,last_estimate=9,last_reported=150,last_sample_pos=pos-3,last_step=0}}
                control_fixture.policy_record={pos=pos,entry={kind='extension',owner='mote.memory',entry_kind='policy',payload=payload}}
                records[pos]=control_fixture.policy_record
            end
            control_fixture.token_cost=1
            local mote={json={},tokens={},history={},model={},ui={}}
            notices_fixture={}
            mote.ui.notify=function(text,opts) notices_fixture[#notices_fixture+1]=opts.level..': '..text end
            mote.json.array=function() return {} end
            mote.tokens.estimate_message=function(message)
                local cost=control_fixture.token_cost
                return type(cost)=='function' and cost(message) or cost
            end
            mote.tokens.estimate=function(_) return 0 end
            mote.history.bound=function() return #records end
            mote.history.latest=function(_,_) return control_fixture.policy_record end
            mote.history.read=function(first,last) local out={}; for i=first,last do if records[i] then out[#out+1]=records[i] end end; return out end
            mote.history.record_extension=function(kind,payload)
                local pos=#records+1
                records[pos]={pos=pos,entry={kind='extension',owner='mote.memory',entry_kind=kind,payload=payload}}
                return pos
            end
            mote.model.request=function(_) model_calls_fixture.count=model_calls_fixture.count+1; return {text='A concise historical summary.'} end
            local blocks={set_budget=function() return true end,
                view=function() return {records=records,blocks={},edges=edges} end,
                candidates=function() return control_fixture.candidates end,
                token_cost=function(record) return mote.tokens.estimate_message({kind='conversation',entry=record.entry}) end,
                active_and_recent=function() return nil,{} end,
                summary_message=function(block) return {kind='conversation',entry={kind='user',text=block.summary}} end}
            package.preload['./projection.lua']=function() return assert(load(projection_source))() end
            package.preload['./policy.lua']=function() return assert(load(policy_source))() end
            package.preload['./ledger.lua']=function() return assert(load(ledger_source))() end
            local registered={}; local runtime={snapshot=nil,report=nil,session_id=nil}
            mote.context={register=function(spec) registered=spec end}
            assert(load(manager_source))().setup(mote,{preserve_recent_tokens=0},blocks,runtime)
            manager_select=registered.select; manager_runtime=runtime
        "#).exec().unwrap();
        Self {
            lua: lua.clone(),
            select: lua.globals().get("manager_select").unwrap(),
            control: lua.globals().get("control_fixture").unwrap(),
            model_calls: lua.globals().get("model_calls_fixture").unwrap(),
        }
    }

    fn context(&self, through: usize, remaining: i64) -> Table {
        self.context_window(through, remaining, 200)
    }

    fn context_window(&self, through: usize, remaining: i64, window: i64) -> Table {
        self.lua.load(format!("return {{session_id='s1',generation=1,owner='mote.memory',through={through},guidance='Stable guidance prefix',remaining_tokens={remaining},tools={{{{name='memory_compress'}},{{name='memory_recall'}},{{name='memory_search'}}}},model={{model='test-model',connection='test-connection',limits={{window={window},reserve=0,framing=0}}}}}}"))
            .eval().unwrap()
    }

    fn messages(&self, items: Table) -> Vec<Message> {
        items
            .sequence_values::<Table>()
            .map(|item| {
                let item = item.unwrap();
                // Resolve references the way the host does, without the tag.
                let entry: Table = if item.get::<String>("kind").unwrap() == "history" {
                    let records: Table = self.control.get("records").unwrap();
                    let record: Table = records.get(item.get::<i64>("first").unwrap()).unwrap();
                    record.get("entry").unwrap()
                } else {
                    let msg: Table = item.get("message").unwrap();
                    if msg.get::<String>("kind").unwrap() == "instruction" {
                        return Message::Instruction(msg.get("text").unwrap());
                    }
                    msg.get("entry").unwrap()
                };
                match entry.get::<String>("kind").unwrap().as_str() {
                    "user" => Message::Conversation(Entry::User(entry.get("text").unwrap())),
                    "assistant" => {
                        let r: Table = entry.get("reply").unwrap();
                        let calls: Table = r
                            .get("calls")
                            .unwrap_or_else(|_| self.lua.create_table().unwrap());
                        let calls = calls
                            .sequence_values::<Table>()
                            .map(|call| {
                                let call = call.unwrap();
                                Ok(mote::contracts::Call {
                                    id: call.get("id")?,
                                    name: call.get("name")?,
                                    args: call.get("args")?,
                                })
                            })
                            .collect::<mlua::Result<Vec<_>>>()
                            .unwrap();
                        Message::Conversation(Entry::Assistant(Reply {
                            sources: Vec::new(),
                            effort: None,
                            replay: None,
                            text: r.get("text").unwrap_or_default(),
                            calls,
                            usage: None,
                            metadata: None,
                        }))
                    }
                    "tool" => {
                        let o: Table = entry.get("outcome").unwrap();
                        let id: String = o.get("id").unwrap_or_default();
                        let text: String = o.get("content").unwrap_or_default();
                        Message::Conversation(Entry::Tool(Outcome::new(
                            id,
                            Status::Succeeded,
                            text,
                        )))
                    }
                    other => panic!("unexpected entry kind {other}"),
                }
            })
            .collect()
    }

    fn append(&self, source: &str) {
        self.lua.load(source).exec().unwrap();
    }
}

#[test]
fn prepared_nudge_is_request_only_trailing_user_and_preserves_system_prefix_on_provider_wires() {
    let fx = ManagerFixture::new(8);
    let items: Table = fx.select.call(fx.context(8, 200)).unwrap();
    let messages = fx.messages(items);
    let text = match messages.last().unwrap() {
        Message::Conversation(Entry::User(t)) => t,
        _ => panic!("nudge is trailing user"),
    };
    assert!(text.starts_with("Memory suggestion"));
    assert!(
        matches!(
            messages.get(messages.len() - 2),
            Some(Message::Conversation(Entry::Tool(_)))
        ),
        "nudge follows tool-result tail"
    );
    let openai_encoded = OpenAiDecoder
        .encode(
            &resolved("openai", "api-key", "test-model"),
            &request(messages.clone()),
        )
        .unwrap();
    let openai: Value = serde_json::from_slice(&openai_encoded.body).unwrap();
    assert_eq!(openai["instructions"], "Stable guidance prefix");
    assert_eq!(
        openai["input"].as_array().unwrap().last().unwrap()["role"],
        "user"
    );
    assert!(
        openai["input"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("Memory suggestion")
    );
    let responses = openai["input"].as_array().unwrap();
    let call = responses
        .iter()
        .find(|item| item["type"] == "function_call" && item["name"] == "lookup")
        .unwrap();
    assert_eq!(call["call_id"], "call_tail");
    assert_eq!(call["arguments"], r#"{"city":"Paris"}"#);
    let output = responses
        .iter()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == "call_tail")
        .unwrap();
    assert_eq!(output["call_id"], "call_tail");
    assert_eq!(output["output"], "sunny in Paris");
    let retry = OpenAiDecoder
        .encode(
            &resolved("openai", "api-key", "test-model"),
            &request(messages.clone()),
        )
        .unwrap();
    assert_eq!(
        retry.body, openai_encoded.body,
        "prepared request retry is byte-identical"
    );
    let go = OpenCodeGoDecoder::new("s1")
        .encode(
            &resolved("opencode-go", OPENCODE_CONNECTION, "deepseek-v4.1-flash"),
            &request(messages.clone()),
        )
        .unwrap();
    let go: Value = serde_json::from_slice(&go.body).unwrap();
    assert_eq!(
        go["messages"].as_array().unwrap().last().unwrap()["role"],
        "user"
    );
    let chat_messages = go["messages"].as_array().unwrap();
    let chat_call = chat_messages
        .iter()
        .find(|message| message["role"] == "assistant" && !message["tool_calls"].is_null())
        .unwrap();
    assert_eq!(chat_call["tool_calls"][0]["id"], "call_tail");
    assert_eq!(
        chat_call["tool_calls"][0]["function"]["arguments"],
        r#"{"city":"Paris"}"#
    );
    let chat_output = chat_messages
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == "call_tail")
        .unwrap();
    assert_eq!(chat_output["tool_call_id"], "call_tail");
    assert_eq!(chat_output["content"], "sunny in Paris");
    let mut anthropic = resolved("anthropic", "anthropic", "test-model");
    anthropic.kind = ConnectionKind::ApiKey;
    let (shared, _) = to_genai_chat_request(&anthropic, &request(messages)).unwrap();
    assert_eq!(shared.system.as_deref(), Some("Stable guidance prefix"));
    assert_eq!(
        shared.messages.last().unwrap().role,
        genai::chat::ChatRole::User
    );
    let call = shared
        .messages
        .iter()
        .flat_map(|message| message.content.tool_calls())
        .find(|call| call.call_id == "call_tail")
        .unwrap();
    assert_eq!(call.fn_name, "lookup");
    assert_eq!(call.fn_arguments, serde_json::json!({"city":"Paris"}));
    let tool_response = shared
        .messages
        .iter()
        .flat_map(|message| message.content.parts())
        .find_map(|part| match part {
            genai::chat::ContentPart::ToolResponse(response) if response.call_id == "call_tail" => {
                Some(response)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(tool_response.content, "sunny in Paris");

    fx.control
        .set(
            "candidates",
            fx.lua
                .load("return {spans={},protected={},pending={0,0,0},counts={0,0,0}}")
                .eval::<Table>()
                .unwrap(),
        )
        .unwrap();
    fx.append("local r=control_fixture.records; r[#r+1]={pos=#r+1,entry={kind='assistant',reply={text='quiet response',calls={},metadata={connection='test-connection',model='test-model'},usage={input_tokens=90,cached_tokens=30,output_tokens=10}}}}") ;
    let quiet = fx.messages(fx.select.call(fx.context(10, 200)).unwrap());
    assert!(!quiet.iter().any(
        |m| matches!(m,Message::Conversation(Entry::User(t)) if t.starts_with("Memory suggestion"))
    ));
    let quiet_wire = OpenAiDecoder
        .encode(
            &resolved("openai", "api-key", "test-model"),
            &request(quiet),
        )
        .unwrap();
    let quiet_wire: Value = serde_json::from_slice(&quiet_wire.body).unwrap();
    assert_eq!(quiet_wire["instructions"], openai["instructions"]);
    let quiet_input = quiet_wire["input"].as_array().unwrap();
    let quiet_call = quiet_input
        .iter()
        .find(|item| item["type"] == "function_call" && item["name"] == "lookup")
        .unwrap();
    assert_eq!(quiet_call["call_id"], "call_tail");
    assert_eq!(quiet_call["arguments"], r#"{"city":"Paris"}"#);
    let quiet_output = quiet_input
        .iter()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == "call_tail")
        .unwrap();
    assert_eq!(quiet_output["call_id"], "call_tail");
    assert_eq!(quiet_output["output"], "sunny in Paris");
    let runtime: Table = fx.lua.globals().get::<Table>("manager_runtime").unwrap();
    assert_eq!(runtime.get::<String>("session_id").unwrap(), "s1");
    assert_eq!(
        runtime
            .get::<Table>("snapshot")
            .unwrap()
            .get::<usize>("through")
            .unwrap(),
        10
    );
    let records: Table = fx.control.get("records").unwrap();
    assert!(
        records
            .sequence_values::<Table>()
            .all(|r| !format!("{:?}", r.unwrap()).contains("Memory suggestion"))
    );
}

#[test]
fn no_room_omits_only_nudge_and_suppression_does_not_disable_budget_recovery() {
    let no_room = ManagerFixture::new(8);
    let items: Table = no_room.select.call(no_room.context(8, 9)).unwrap();
    let runtime: Table = no_room.lua.globals().get("manager_runtime").unwrap();
    assert_eq!(
        runtime
            .get::<Table>("snapshot")
            .unwrap()
            .get::<Table>("decision")
            .unwrap()
            .get::<String>("reason")
            .unwrap(),
        "no_room"
    );
    assert_eq!(no_room.model_calls.get::<i64>("count").unwrap(), 0);
    assert!(!no_room.messages(items).iter().any(
        |m| matches!(m,Message::Conversation(Entry::User(t)) if t.starts_with("Memory suggestion"))
    ));

    let recovery = ManagerFixture::with_muted(10, true);
    recovery.append(
        "control_fixture.records[1].entry.outcome.content=string.rep('large evidence ',1000)
         control_fixture.token_cost=function(message)
            local outcome=message.entry and message.entry.outcome
            return outcome and math.max(1,#outcome.content//4) or 1
         end",
    );
    let items: Table = recovery
        .select
        .call(recovery.context_window(11, 1200, 2000))
        .unwrap();
    assert_eq!(
        recovery.model_calls.get::<i64>("count").unwrap(),
        0,
        "budget recovery never asks a model for a summary"
    );
    let shortened = recovery.messages(items.clone());
    assert!(
        matches!(&shortened[1], Message::Conversation(Entry::Tool(o))
            if o.content.contains("[truncated for context space") && o.content.len() < 5_000),
        "the old large tool result is shortened"
    );
    assert!(!recovery.messages(items).iter().any(
        |m| matches!(m,Message::Conversation(Entry::User(t)) if t.starts_with("Memory suggestion"))
    ));
}

#[test]
fn successful_fold_evidence_retires_breaker_and_uses_post_fold_usage_once() {
    let fx = ManagerFixture::with_usage(8, false, 160_000);
    let _: Table = fx
        .select
        .call(fx.context_window(8, 200_000, 200_000))
        .unwrap();
    fx.control.set("candidates", fx.lua.load("return {spans={{first=1,last=2,tier=1,tokens=100000,chars=5000,ids={}}},protected={},pending={100000,0,0},counts={0,0,0}}").eval::<Table>().unwrap()).unwrap();
    fx.append(r#"
        local r=control_fixture.records
        local pos=#r+1
        r[pos]={pos=pos,entry={kind='assistant',reply={text='',metadata={connection='test-connection',model='test-model'},usage={input_tokens=usage_input,cached_tokens=20,output_tokens=10},calls={{id='f1',name='memory_compress',args='{}'},{id='f2',name='memory_compress',args='{}'},{id='f3',name='memory_compress',args='{}'}}}}}
        for _,id in ipairs({'f1','f2','f3'}) do local p=#r+1; r[p]={pos=p,entry={kind='tool',outcome={id=id,status='succeeded',content='Compression failed: rejected'}}} end
    "#);
    let failed: Table = fx
        .select
        .call(fx.context_window(13, 200_000, 200_000))
        .unwrap();
    let runtime: Table = fx.lua.globals().get("manager_runtime").unwrap();
    let decision: Table = runtime
        .get::<Table>("snapshot")
        .unwrap()
        .get("decision")
        .unwrap();
    assert!(
        decision.get::<bool>("rescue").unwrap(),
        "three accepted failures arm one rescue"
    );
    assert!(fx.messages(failed).iter().any(
        |m| matches!(m,Message::Conversation(Entry::User(t)) if t.contains("One recovery attempt"))
    ));

    let callback: Function = runtime.get("record_fold").unwrap();
    fx.append("local r=control_fixture.records; local p=#r+1; r[p]={pos=p,entry={kind='assistant',reply={text='',metadata={connection='test-connection',model='test-model'},usage={input_tokens=usage_input,cached_tokens=50,output_tokens=10},calls={{id='fold-1',name='memory_compress',args='{}'}}}}}");
    let call: Table = fx.lua.load("return {id='fold-1'}").eval().unwrap();
    let result: Table = fx
        .lua
        .load("return {folds={{first=1,last=2,tier=1,source=50000,summary=10000,saved=40000}}}")
        .eval()
        .unwrap();
    assert!(callback.call::<bool>((call, result)).unwrap());
    fx.append("local r=control_fixture.records; local p=#r+1; r[p]={pos=p,entry={kind='tool',outcome={id='fold-1',status='succeeded',content='Compressed blocks: b1 [1–2] topic'}}}; p=#r+1; r[p]={pos=p,entry={kind='assistant',reply={text='done',calls={},metadata={connection='test-connection',model='test-model'},usage={input_tokens=125000,cached_tokens=50000,output_tokens=10}}}}");
    let _: Table = fx
        .select
        .call(fx.context_window(18, 200_000, 200_000))
        .unwrap();
    let snapshot: Table = runtime.get::<Table>("snapshot").unwrap();
    let meter: Table = snapshot
        .get::<Table>("facts")
        .unwrap()
        .get("meter")
        .unwrap();
    assert_eq!(meter.get::<String>("source").unwrap(), "usage");
    assert_eq!(
        meter.get::<i64>("used").unwrap(),
        125_000,
        "post-fold provider usage is not discounted twice"
    );
    let records: Table = fx.control.get("records").unwrap();
    let last: Table = records.get(records.raw_len()).unwrap();
    let state: Table = last
        .get::<Table>("entry")
        .unwrap()
        .get::<Table>("payload")
        .unwrap()
        .get("state")
        .unwrap();
    assert_eq!(
        state.get::<i64>("failures").unwrap(),
        0,
        "saved >=500 clears failure breaker"
    );
    assert!(
        state.get::<bool>("stalled").unwrap(),
        "low T1 harvest records stalled state"
    );
    assert_eq!(
        state.get::<i64>("reclaimed_pending").unwrap(),
        0,
        "fresh post-fold usage clears reclaimed debt"
    );
}

#[test]
fn route_scale_resets_stamps_when_history_event_cursor_matches_through() {
    let fx = ManagerFixture::new(8);
    fx.append(r#"
        local r=control_fixture.records
        local a=#r+1
        r[a]={pos=a,entry={kind='assistant',reply={text='',calls={{id='old-failure',name='memory_compress',args='{}'}},metadata={connection='old-connection',model='old-model'},usage={input_tokens=150,cached_tokens=20,output_tokens=10}}}}
        local t=#r+1
        r[t]={pos=t,entry={kind='tool',outcome={id='old-failure',status='failed',content='Compression failed: rejected'}}}
        local p=#r+1
        local old_route='old-connection'..string.char(0)..'old-model'
        local payload={policy_version=1,through=p-1,route=old_route,state={by_tier={[2]=150},base=140,shown=150,failures=1,last_event=p,last_step=5}}
        control_fixture.policy_record={pos=p,entry={kind='extension',owner='mote.memory',entry_kind='policy',payload=payload}}
        r[p]=control_fixture.policy_record
    "#);
    let _: Table = fx.select.call(fx.context(11, 200)).unwrap();
    let records: Table = fx.control.get("records").unwrap();
    let saved: Table = records
        .get::<Table>(records.raw_len())
        .unwrap()
        .get::<Table>("entry")
        .unwrap()
        .get::<Table>("payload")
        .unwrap()
        .get("state")
        .unwrap();
    assert_eq!(saved.get::<i64>("base").unwrap(), 0);
    assert_eq!(saved.get::<i64>("shown").unwrap(), 0);
    assert_eq!(
        saved
            .get::<Table>("by_tier")
            .unwrap()
            .get::<i64>(2)
            .unwrap(),
        0
    );
    assert_eq!(
        saved.get::<i64>("failures").unwrap(),
        1,
        "old failure outcome is not replayed across the cursor"
    );
    assert_eq!(
        saved.get::<i64>("last_event").unwrap(),
        11,
        "route scale does not forge an outcome ID"
    );
}

#[test]
fn first_activation_report_uses_reply_route_or_marks_missing_provenance_unverified() {
    let fx = ManagerFixture::with_usage(8, false, 150);
    fx.append("control_fixture.records[2].entry.reply.metadata={connection='route-A',model='model-A'}; control_fixture.records[2].entry.reply.usage.input_tokens=100; control_fixture.records[4].entry.reply.metadata={connection='route-A',model='model-A'}; control_fixture.records[4].entry.reply.usage.input_tokens=110");
    let _: Table = fx.select.call(fx.context(8, 200)).unwrap();
    let runtime: Table = fx.lua.globals().get("manager_runtime").unwrap();
    let report: Table = runtime.get::<Function>("report").unwrap().call(()).unwrap();
    assert_eq!(
        report.get::<i64>("new").unwrap(),
        10,
        "route-A samples 100→110 contribute 10; first route-B sample contributes 0"
    );

    let missing = ManagerFixture::with_usage(8, false, 150);
    missing.append("control_fixture.records[2].entry.reply.metadata=nil; control_fixture.records[4].entry.reply.metadata=nil");
    let _: Table = missing.select.call(missing.context(8, 200)).unwrap();
    let runtime: Table = missing.lua.globals().get("manager_runtime").unwrap();
    let report: Table = runtime.get::<Function>("report").unwrap().call(()).unwrap();
    assert_eq!(
        report.get::<i64>("new").unwrap(),
        0,
        "unverified earlier rows are not merged into the current route cohort"
    );
    assert!(
        report.get::<bool>("partial").unwrap(),
        "missing route provenance remains partial"
    );
}

#[test]
fn metadata_less_accepted_reply_counts_ignored_once_without_meter_calibration() {
    let fx = ManagerFixture::new(8);
    fx.append("control_fixture.token_cost=160; for _,record in ipairs(control_fixture.records) do local entry=record.entry; if entry.kind=='assistant' then entry.reply.metadata=nil; entry.reply.usage=nil end end");
    let prepared: Table = fx.select.call(fx.context_window(8, 1990, 2000)).unwrap();
    let runtime: Table = fx.lua.globals().get("manager_runtime").unwrap();
    let snapshot: Table = runtime.get("snapshot").unwrap();
    let decision: Table = snapshot.get("decision").unwrap();
    assert_eq!(decision.get::<String>("reason").unwrap(), "escalation");
    assert_eq!(decision.get::<String>("action").unwrap(), "send");
    assert_eq!(
        snapshot
            .get::<Table>("facts")
            .unwrap()
            .get::<Table>("meter")
            .unwrap()
            .get::<String>("source")
            .unwrap(),
        "estimate"
    );
    assert!(fx.messages(prepared).iter().any(
        |message| matches!(message, Message::Conversation(Entry::User(text)) if text.starts_with("Memory suggestion"))
    ));

    fx.append("local r=control_fixture.records; local pos=#r+1; r[pos]={pos=pos,entry={kind='assistant',reply={text='accepted response without optional route metadata',calls={}}}}");
    let through = fx.control.get::<Table>("records").unwrap().raw_len();
    let _: Table = fx
        .select
        .call(fx.context_window(through, 1990, 2000))
        .unwrap();
    let state = || {
        let records: Table = fx.control.get("records").unwrap();
        records
            .get::<Table>(records.raw_len())
            .unwrap()
            .get::<Table>("entry")
            .unwrap()
            .get::<Table>("payload")
            .unwrap()
            .get::<Table>("state")
            .unwrap()
    };
    assert_eq!(
        state().get::<i64>("ignored").unwrap(),
        1,
        "accepted metadata-less reply counts as ignored"
    );
    let quiet_through = fx.control.get::<Table>("records").unwrap().raw_len();
    let _: Table = fx
        .select
        .call(fx.context_window(quiet_through, 1990, 2000))
        .unwrap();
    assert_eq!(
        state().get::<i64>("ignored").unwrap(),
        1,
        "quiet replay does not count the same completion twice"
    );
    let quiet_meter: Table = runtime
        .get::<Table>("snapshot")
        .unwrap()
        .get::<Table>("facts")
        .unwrap()
        .get("meter")
        .unwrap();
    assert_eq!(
        quiet_meter.get::<String>("source").unwrap(),
        "estimate",
        "unknown-route usage never calibrates meter"
    );
}

#[test]
fn assistant_entry_between_users_keeps_its_role_on_provider_wires() {
    let summary = "Historical summary: the user is investigating memory wire format.";
    let input = vec![
        Message::Conversation(Entry::User("first user entry".into())),
        Message::Conversation(Entry::Assistant(Reply {
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: summary.into(),
            calls: vec![],
            usage: None,
            metadata: None,
        })),
        Message::Conversation(Entry::User("second user entry".into())),
    ];
    let openai = OpenAiDecoder
        .encode(
            &resolved("openai", "api-key", "test-model"),
            &request(input.clone()),
        )
        .unwrap();
    let openai: Value = serde_json::from_slice(&openai.body).unwrap();
    assert_eq!(openai["instructions"], Value::Null);
    assert_eq!(openai["input"][0]["role"], "user");
    assert_eq!(openai["input"][1]["role"], "assistant");
    assert_eq!(openai["input"][1]["content"], summary);
    assert_eq!(openai["input"][2]["role"], "user");
    let go = OpenCodeGoDecoder::new("session-test")
        .encode(
            &resolved("opencode-go", OPENCODE_CONNECTION, "deepseek-v4.1-flash"),
            &request(input.clone()),
        )
        .unwrap();
    let go: Value = serde_json::from_slice(&go.body).unwrap();
    assert_eq!(go["messages"][0]["role"], "user");
    assert_eq!(go["messages"][1]["role"], "assistant");
    assert_eq!(go["messages"][1]["content"], summary);
    assert_eq!(go["messages"][2]["role"], "user");
    let mut anthropic = resolved("anthropic", "anthropic", "test-model");
    anthropic.kind = ConnectionKind::ApiKey;
    let (shared, _) = to_genai_chat_request(&anthropic, &request(input)).unwrap();
    assert!(shared.system.is_none());
    assert_eq!(shared.messages.len(), 3);
    assert_eq!(shared.messages[0].role, genai::chat::ChatRole::User);
    assert_eq!(shared.messages[1].role, genai::chat::ChatRole::Assistant);
    assert_eq!(shared.messages[1].content.texts(), vec![summary]);
    assert_eq!(shared.messages[2].role, genai::chat::ChatRole::User);
}

#[test]
fn notices_say_what_changed_once_and_saved_ones_never_reach_the_model() {
    let notices = |fixture: &ManagerFixture| -> Vec<String> {
        fixture
            .lua
            .load("local out=notices_fixture; notices_fixture={}; return out")
            .eval()
            .unwrap()
    };
    let sent = ManagerFixture::new(10);
    let _: Table = sent.select.call(sent.context(10, 200)).unwrap();
    assert_eq!(
        notices(&sent),
        ["info: Asked the model to fold older messages (1-2, about 26.0K tokens)."]
    );

    let muted = ManagerFixture::with_muted(10, true);
    // Past the two steps the policy waits for a fresh usage report.
    muted.append("control_fixture.policy_record.entry.payload.state.estimates=2");
    let _: Table = muted.select.call(muted.context(11, 200)).unwrap();
    assert_eq!(
        notices(&muted),
        ["warning: Fold reminders are paused: the model ignored the last ones. See /memory."]
    );
    // A saved notice lands in history before the next step.
    muted.append(
        "local r=control_fixture.records; r[#r+1]={pos=#r+1,entry={kind='extension',owner='mote.notice',
         entry_kind='notice',payload={text='Fold reminders are paused',level='warning'}}}
         control_fixture.edges[#r]=true",
    );
    let through: usize = muted
        .lua
        .load("return #control_fixture.records")
        .eval()
        .unwrap();
    let items: Table = muted.select.call(muted.context(through, 200)).unwrap();
    assert_eq!(notices(&muted), Vec::<String>::new(), "said once");
    assert!(
        !format!("{:?}", muted.messages(items)).contains("Fold reminders"),
        "notices stay out of the request"
    );
}
