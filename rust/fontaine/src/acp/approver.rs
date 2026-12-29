//! The client answers where a person would. `AcpApprover` is an [`Approver`], so it is reached
//! only from the pipeline's `ask_human`, after the hooks, the floor, the rules, the mode and the
//! guardian have all had their say, and every answer it gives is one a person at the terminal
//! could have given: never an allow-always, and nothing it says outlives the session.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use agent_client_protocol_schema::v1::{
    ContentBlock, CreateElicitationRequest, CreateElicitationResponse, ElicitationAction,
    ElicitationContentValue, ElicitationFormMode, ElicitationSchema, ElicitationSessionScope,
    EnumOption, MultiSelectPropertySchema, NoticeSeverity, PermissionOption, PermissionOptionKind,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse, SessionUpdate,
    StringPropertySchema, TextContent, ToolCall, ToolCallContent, ToolCallId, ToolCallStatus,
    ToolCallUpdate, ToolCallUpdateFields,
};
use fontaine_sdk::core::permissions::{Answer, ApprovalRequest, Approver};
use fontaine_sdk::tools::ask_user::{Question, QuestionAnswer, QuestionReply};
use fontaine_sdk::tools::gate::ROOT_AGENT;
use fontaine_sdk::tools::mcp::elicitation::{ElicitForm, ElicitReply};
use futures::future::BoxFuture;
use serde_json::{Map, Value};

use super::session::Channel;
use super::translate::{diff_content, kind_of, tool_title};

pub const ALLOW_ONCE: &str = "allow_once";
pub const ALLOW_SESSION: &str = "allow_always";
pub const REJECT: &str = "reject_once";

pub struct AcpApprover {
    channel: Channel,
    root: PathBuf,
    synthetic: AtomicU64,
}

impl AcpApprover {
    pub fn new(channel: Channel, root: PathBuf) -> AcpApprover {
        AcpApprover {
            channel,
            root,
            synthetic: AtomicU64::new(1),
        }
    }
}

/// The options a prompt offers: "allow for this session" only when a rule can act, and never an
/// always-allow that would reach the user's settings.
pub fn options(request: &ApprovalRequest) -> Vec<PermissionOption> {
    let mut options = vec![PermissionOption::new(
        ALLOW_ONCE,
        "Allow once",
        PermissionOptionKind::AllowOnce,
    )];
    if request.offers.session {
        let name = match &request.proposed_rule {
            Some(rule) => format!("Allow for this session ({rule})"),
            None => "Allow for this session".to_string(),
        };
        options.push(PermissionOption::new(
            ALLOW_SESSION,
            name,
            PermissionOptionKind::AllowAlways,
        ));
    }
    options.push(PermissionOption::new(
        REJECT,
        "Deny",
        PermissionOptionKind::RejectOnce,
    ));
    options
}

/// The call the prompt is about, with why it is asked and what it would change.
pub fn tool_call_update(
    root: &std::path::Path,
    request: &ApprovalRequest,
    id: &str,
) -> ToolCallUpdate {
    let mut content = vec![ToolCallContent::from(ContentBlock::Text(TextContent::new(
        request.reason.as_str(),
    )))];
    if let Some(preview) = &request.preview {
        content.extend(diff_content(root, preview));
    }
    ToolCallUpdate::new(
        ToolCallId::new(id),
        ToolCallUpdateFields::new()
            .title(tool_title(&request.tool, &request.args))
            .kind(kind_of(&request.tool))
            .raw_input(request.args.clone())
            .content(content),
    )
}

/// What the client's reply decides. Anything it cannot read is a denial.
pub fn decode(offered_session: bool, reply: Result<Value, super::router::RequestError>) -> Answer {
    let deny = Answer::Deny { feedback: None };
    let Ok(reply) = reply else { return deny };
    let Ok(response) = serde_json::from_value::<RequestPermissionResponse>(reply) else {
        return deny;
    };
    let RequestPermissionOutcome::Selected(selected) = response.outcome else {
        return deny;
    };
    match &*selected.option_id.0 {
        ALLOW_ONCE => Answer::AllowOnce,
        ALLOW_SESSION if offered_session => Answer::AllowSession,
        _ => deny,
    }
}

impl Approver for AcpApprover {
    fn approve<'a>(&'a self, request: ApprovalRequest) -> BoxFuture<'a, Answer> {
        Box::pin(async move {
            // The client must know a call before it is asked about it: a subagent's calls were
            // never announced, and neither was one without an id.
            let announce = request.agent != ROOT_AGENT || request.tool_use_id.is_none();
            let id = match &request.tool_use_id {
                Some(id) => id.clone(),
                None => format!(
                    "fontaine-prompt-{}",
                    self.synthetic.fetch_add(1, Ordering::Relaxed)
                ),
            };
            if announce {
                let mut title = tool_title(&request.tool, &request.args);
                if !request.agent_name.is_empty() {
                    title = format!("{} ({})", title, request.agent_name);
                }
                self.channel.update(SessionUpdate::ToolCall(
                    ToolCall::new(ToolCallId::new(id.as_str()), title)
                        .kind(kind_of(&request.tool))
                        .status(ToolCallStatus::Pending)
                        .raw_input(request.args.clone()),
                ));
            }
            let asked = RequestPermissionRequest::new(
                self.channel.id().to_string(),
                tool_call_update(&self.root, &request, &id),
                options(&request),
            );
            let reply = self
                .channel
                .request(
                    "session/request_permission",
                    serde_json::to_value(&asked).expect("a permission request serializes"),
                )
                .await;
            let answer = decode(request.offers.session, reply);
            if announce {
                // No result follows a call nobody announced, so the card ends here.
                let status = if matches!(answer, Answer::Deny { .. }) {
                    ToolCallStatus::Failed
                } else {
                    ToolCallStatus::Completed
                };
                self.channel
                    .update(SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                        ToolCallId::new(id.as_str()),
                        ToolCallUpdateFields::new().status(status),
                    )));
            }
            answer
        })
    }

    fn notice(&self, message: &str) {
        self.channel.notice(NoticeSeverity::Info, message);
    }

    fn warn(&self, message: &str) {
        self.channel.notice(NoticeSeverity::Warning, message);
    }

    fn ask_user<'a>(
        &'a self,
        _agent: &'a str,
        questions: Vec<Question>,
    ) -> BoxFuture<'a, QuestionReply> {
        Box::pin(async move {
            if !self.channel.caps().elicitation_form {
                return QuestionReply::Unavailable;
            }
            let asked = CreateElicitationRequest::new(
                ElicitationFormMode::new(
                    ElicitationSessionScope::new(self.channel.id().to_string()),
                    questions_schema(&questions),
                ),
                "The agent has a question for you",
            );
            let reply = self
                .channel
                .request(
                    "elicitation/create",
                    serde_json::to_value(&asked).expect("an elicitation request serializes"),
                )
                .await;
            decode_answers(&questions, reply)
        })
    }

    fn elicit<'a>(&'a self, form: ElicitForm) -> BoxFuture<'a, ElicitReply> {
        Box::pin(async move {
            if !self.channel.caps().elicitation_form {
                return ElicitReply::Cancel;
            }
            let schema = serde_json::to_value(&form.schema)
                .ok()
                .and_then(|schema| serde_json::from_value::<ElicitationSchema>(schema).ok());
            let Some(schema) = schema else {
                self.channel.notice(
                    NoticeSeverity::Warning,
                    &format!(
                        "the form MCP server `{}` asked for cannot be shown in the editor and was cancelled",
                        form.server
                    ),
                );
                return ElicitReply::Cancel;
            };
            let asked = CreateElicitationRequest::new(
                ElicitationFormMode::new(
                    ElicitationSessionScope::new(self.channel.id().to_string()),
                    schema,
                ),
                format!("[{}] {}", form.server, form.message),
            );
            let reply = self
                .channel
                .request(
                    "elicitation/create",
                    serde_json::to_value(&asked).expect("an elicitation request serializes"),
                )
                .await;
            decode_form(reply)
        })
    }
}

fn question_key(at: usize) -> String {
    format!("question_{}", at + 1)
}

fn other_key(at: usize) -> String {
    format!("question_{}_other", at + 1)
}

/// One property per question, titled by its header and described by the question, plus an
/// optional string for the free-text answer every question takes. Nothing is required: a person
/// may answer a question by typing alone.
pub fn questions_schema(questions: &[Question]) -> ElicitationSchema {
    let mut schema = ElicitationSchema::new();
    for (at, question) in questions.iter().enumerate() {
        let options: Vec<EnumOption> = question
            .options
            .iter()
            .map(|o| {
                EnumOption::new(o.label.as_str(), o.label.as_str())
                    .description(o.description.as_str())
            })
            .collect();
        schema = if question.multi_select {
            schema.property(
                question_key(at),
                MultiSelectPropertySchema::titled(options)
                    .title(question.header.as_str())
                    .description(question.question.as_str()),
                false,
            )
        } else {
            schema.property(
                question_key(at),
                StringPropertySchema::new()
                    .title(question.header.as_str())
                    .description(question.question.as_str())
                    .one_of(options),
                false,
            )
        };
        schema = schema.property(
            other_key(at),
            StringPropertySchema::new()
                .title(format!("{}: other", question.header))
                .description("Your own answer, instead of or beside the choices"),
            false,
        );
    }
    schema
}

/// What the client's answer to an elicitation came to.
enum Elicited {
    Accepted(std::collections::BTreeMap<String, ElicitationContentValue>),
    Declined,
    Dismissed,
    /// A client error, a disconnect or an answer that is not one.
    Failed,
}

fn read(reply: Result<Value, super::router::RequestError>) -> Elicited {
    let Ok(reply) = reply else {
        return Elicited::Failed;
    };
    let Ok(response) = serde_json::from_value::<CreateElicitationResponse>(reply) else {
        return Elicited::Failed;
    };
    match response.action {
        ElicitationAction::Accept(accept) => Elicited::Accepted(accept.content.unwrap_or_default()),
        ElicitationAction::Decline => Elicited::Declined,
        _ => Elicited::Dismissed,
    }
}

/// The values a form was answered with, as the JSON object the MCP server takes.
pub fn decode_form(reply: Result<Value, super::router::RequestError>) -> ElicitReply {
    match read(reply) {
        Elicited::Accepted(content) => {
            let map: Map<String, Value> = content
                .into_iter()
                .filter_map(|(key, value)| Some((key, serde_json::to_value(value).ok()?)))
                .collect();
            ElicitReply::Accept(map)
        }
        Elicited::Declined => ElicitReply::Decline,
        Elicited::Dismissed | Elicited::Failed => ElicitReply::Cancel,
    }
}

/// The answers to `AskUserQuestion`: a question left unanswered makes the whole call declined,
/// as does a form the person declined or dismissed.
pub fn decode_answers(
    questions: &[Question],
    reply: Result<Value, super::router::RequestError>,
) -> QuestionReply {
    let content = match read(reply) {
        Elicited::Accepted(content) => content,
        Elicited::Declined | Elicited::Dismissed => return QuestionReply::Declined,
        Elicited::Failed => return QuestionReply::Unavailable,
    };
    let mut out = Vec::new();
    for (at, question) in questions.iter().enumerate() {
        let known = |label: &str| question.options.iter().any(|o| o.label == label);
        let mut selected: Vec<String> = match content.get(&question_key(at)) {
            Some(ElicitationContentValue::String(label)) => vec![label.clone()],
            Some(ElicitationContentValue::StringArray(labels)) => labels.clone(),
            _ => Vec::new(),
        };
        selected.retain(|label| known(label));
        if !question.multi_select {
            selected.truncate(1);
        }
        let other = match content.get(&other_key(at)) {
            Some(ElicitationContentValue::String(text)) if !text.trim().is_empty() => {
                Some(text.clone())
            }
            _ => None,
        };
        if selected.is_empty() && other.is_none() {
            return QuestionReply::Declined;
        }
        out.push(QuestionAnswer {
            question: question.question.clone(),
            selected,
            other,
        });
    }
    QuestionReply::Answered(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::router::RequestError;
    use fontaine_sdk::core::permissions::Offers;
    use fontaine_sdk::core::tier::Tier;
    use fontaine_sdk::tools::ask_user::QuestionOption;
    use serde_json::json;

    fn request(session: bool) -> ApprovalRequest {
        ApprovalRequest {
            tool: "write".into(),
            agent: ROOT_AGENT.into(),
            agent_name: String::new(),
            tool_use_id: Some("t1".into()),
            args: json!({"path": "a"}),
            summary: "write a".into(),
            arg_rows: String::new(),
            tier: Tier::AllowRule,
            reason: "because".into(),
            offers: Offers {
                session,
                always: true,
            },
            proposed_rule: session.then(|| "write(a)".to_string()),
            preview: None,
        }
    }

    fn selected(id: &str) -> Result<Value, RequestError> {
        Ok(json!({"outcome": {"outcome": "selected", "optionId": id}}))
    }

    #[test]
    fn options_offer_session_only_when_a_rule_can_act_and_never_always() {
        let ids = |session| -> Vec<String> {
            options(&request(session))
                .iter()
                .map(|o| o.option_id.0.to_string())
                .collect()
        };
        assert_eq!(ids(false), ["allow_once", "reject_once"]);
        assert_eq!(ids(true), ["allow_once", "allow_always", "reject_once"]);
    }

    #[test]
    fn a_selection_decides_and_everything_else_denies() {
        assert_eq!(decode(true, selected("allow_once")), Answer::AllowOnce);
        assert_eq!(decode(true, selected("allow_always")), Answer::AllowSession);
        assert!(matches!(
            decode(false, selected("allow_always")),
            Answer::Deny { .. }
        ));
        assert!(matches!(
            decode(true, selected("reject_once")),
            Answer::Deny { .. }
        ));
        assert!(matches!(
            decode(true, selected("made_up")),
            Answer::Deny { .. }
        ));
        assert!(matches!(
            decode(true, Ok(json!({"outcome": {"outcome": "cancelled"}}))),
            Answer::Deny { .. }
        ));
        for failure in [
            Err(RequestError::Cancelled),
            Err(RequestError::Disconnected),
            Err(RequestError::Rejected("no".into())),
            Ok(json!("garbage")),
        ] {
            assert!(matches!(decode(true, failure), Answer::Deny { .. }));
        }
    }

    fn question(multi: bool) -> Question {
        Question {
            question: "Which?".into(),
            header: "Pick".into(),
            options: vec![
                QuestionOption {
                    label: "A".into(),
                    description: "first".into(),
                },
                QuestionOption {
                    label: "B".into(),
                    description: "second".into(),
                },
            ],
            multi_select: multi,
        }
    }

    #[test]
    fn the_form_has_a_titled_property_and_an_optional_other_per_question() {
        let schema = serde_json::to_value(questions_schema(&[question(false)])).unwrap();
        let properties = &schema["properties"];
        assert_eq!(properties["question_1"]["title"], "Pick");
        assert_eq!(properties["question_1"]["description"], "Which?");
        assert!(properties["question_1_other"].is_object());
        assert!(schema["required"].as_array().is_none_or(Vec::is_empty));
    }

    #[test]
    fn answers_are_read_from_the_accepted_form_and_a_decline_declines() {
        let accepted = |content: Value| Ok(json!({"action": "accept", "content": content}));
        let one = [question(false)];
        let QuestionReply::Answered(answers) =
            decode_answers(&one, accepted(json!({"question_1": "B"})))
        else {
            panic!("answered");
        };
        assert_eq!(answers[0].selected, ["B"]);
        let QuestionReply::Answered(answers) = decode_answers(
            &one,
            accepted(json!({"question_1_other": "something else"})),
        ) else {
            panic!("answered");
        };
        assert!(answers[0].selected.is_empty());
        assert_eq!(answers[0].other.as_deref(), Some("something else"));
        assert!(matches!(
            decode_answers(&one, accepted(json!({}))),
            QuestionReply::Declined
        ));
        assert!(matches!(
            decode_answers(&one, Ok(json!({"action": "decline"}))),
            QuestionReply::Declined
        ));
        assert!(matches!(
            decode_answers(&one, Err(RequestError::Disconnected)),
            QuestionReply::Unavailable
        ));
    }
}
