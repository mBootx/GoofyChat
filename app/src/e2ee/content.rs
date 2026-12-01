//! What is inside an encrypted event, and how a conversation's events become the
//! `proto::Message`s the chat screens already know how to show.
//!
//! Messages made from events get ids from [`EVENT_BASE`] up so they never meet the ids of
//! the old (plaintext) messages shown above them. Reactions, edits and pins are events
//! too, applied here in order: the server cannot read any of them.

use proto::{
    CallLog, Layer, Media, Message, NoteQuote, Pinned, Poll, PollVote, Quote, Reaction, SharedPost, SystemEvent, TempFile,
    Track, User,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// First id of messages made from events.
pub const EVENT_BASE: i64 = 1 << 40;

pub fn is_event(message_id: i64) -> bool {
    message_id >= EVENT_BASE
}

pub fn event_id(message_id: i64) -> i64 {
    message_id - EVENT_BASE
}

pub fn message_id(event_id: i64) -> i64 {
    EVENT_BASE + event_id
}

/// A file inside an event. With `key`: an encrypted blob (`id` is the blob id). Without:
/// an older plaintext media id (stickers until they move to encrypted storage).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FileRef {
    pub id: String,
    #[serde(default)]
    pub key: Option<String>,
    pub mime: String,
    #[serde(default)]
    pub name: String,
    /// Plaintext size in bytes.
    pub size: i64,
}

impl FileRef {
    /// The `Media` the screens show; encrypted ones get an `e:` id that
    /// [`super::files::media_url`] knows how to open.
    pub fn media(&self) -> Media {
        let id = if self.key.is_some() { format!("e:{}", self.id) } else { self.id.clone() };
        Media { id, mime: self.mime.clone(), name: self.name.clone(), size: self.size }
    }
}

/// A message.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Body {
    pub body: String,
    pub media: Option<FileRef>,
    /// `media` is a sticker.
    pub sticker: bool,
    /// A copy of the message answered, taken when sent.
    pub reply: Option<Quote>,
    pub track: Option<Track>,
    pub layers: Vec<Layer>,
    pub note: Option<NoteQuote>,
    pub temp_file: Option<TempFile>,
    /// Members mentioned with "@username" (decided by the sender's app).
    pub mentions: Vec<i64>,
    /// Keys of any sticker layers in `layers`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileRef>,
    // 0.8.2: new kinds of messages are fields of a message, so apps before 0.8.2 show the
    // fallback `body` instead of "illisible" (they ignore unknown fields).
    /// A post shared here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post: Option<SharedPost>,
    /// A poll (group conversations).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<Poll>,
    /// The line a call leaves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<CallLog>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Content {
    Message(Body),
    /// Pre-0.7.0 plaintext message re-encrypted during migration ("importé").
    Imported {
        legacy_id: i64,
        sender_id: i64,
        #[serde(default)]
        sender_name: String,
        created_at: i64,
        #[serde(default)]
        edited_at: Option<i64>,
        #[serde(default)]
        reactions: Vec<Reaction>,
        #[serde(default)]
        deleted: bool,
        body: Body,
    },
    /// New text of one of the sender's own messages.
    Edit {
        target: i64,
        body: String,
        #[serde(default)]
        mentions: Vec<i64>,
    },
    /// The sender's reaction to a message, or none to take it back. 0.8.2: with `vote`, it
    /// is the sender's answer to the poll `target` instead (apps before 0.8.2 only see a
    /// reaction taken back).
    Reaction {
        target: i64,
        emoji: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vote: Option<Vec<u32>>,
    },
    /// Pins a message of the conversation, or unpins with none.
    Pin {
        target: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<i64>,
        #[serde(default, skip_serializing_if = "is_false")]
        silent: bool,
    },
}

impl Content {
    /// Counts as unread and notifies. A call's line only does when nobody answered.
    pub fn counts(&self) -> bool {
        match self {
            Content::Message(body) => body.call.as_ref().map_or(true, |c| c.duration_ms == 0),
            _ => false,
        }
    }

    /// Message payload (for registering encrypted files on arrival).
    pub fn body(&self) -> Option<&Body> {
        match self {
            Content::Message(body) | Content::Imported { body, .. } => Some(body),
            _ => None,
        }
    }
}

/// The plaintext of an event. `uid` is random: it names the event for its sender's
/// delete secret, the same on all their devices.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct EventBody {
    pub uid: String,
    pub content: Content,
}

/// An event as this device understood it.
#[derive(Clone, Debug, PartialEq)]
pub struct Decoded {
    pub id: i64,
    pub conversation_id: i64,
    pub created_at: i64,
    /// 0 when unreadable.
    pub sender: i64,
    /// None: not readable here (key missing), or deleted before this device read it.
    pub body: Option<EventBody>,
    pub deleted: bool,
}

/// The pinned message according to the events.
#[derive(Clone, Debug, PartialEq)]
pub struct PinState {
    pub at: i64,
    pub by: i64,
    pub target: Option<i64>,
}

/// Someone who may have left the conversation.
pub fn person(members: &[User], id: i64) -> User {
    person_named(members, id, "")
}

fn person_named(members: &[User], id: i64, fallback_name: &str) -> User {
    members.iter().find(|u| u.id == id).cloned().unwrap_or_else(|| User {
        id,
        display_name: if !fallback_name.is_empty() {
            fallback_name.to_string()
        } else if id == 0 {
            "Inconnu".into()
        } else {
            "Ancien membre".into()
        },
        ..Default::default()
    })
}

fn bubble(event: &Decoded, sender: User, body: &Body) -> Message {
    Message {
        id: message_id(event.id),
        conversation_id: event.conversation_id,
        sender,
        body: body.body.clone(),
        media: body.media.as_ref().map(FileRef::media),
        created_at: event.created_at,
        reply: body.reply.clone(),
        reactions: vec![],
        deleted: false,
        track: body.track.clone(),
        edited_at: None,
        mentions: body.mentions.clone(),
        sticker: body.sticker,
        layers: body.layers.clone(),
        note: body.note.clone(),
        temp_file: body.temp_file.clone(),
        system: None,
        imported: false,
        post: body.post.clone(),
        poll: body.poll.clone().map(|p| Poll { votes: vec![], ..p }),
        call: body.call.clone(),
    }
}

/// A poll as sent: trimmed, 2 to `POLL_OPTIONS` distinct non-empty answers.
pub fn clean_poll(question: &str, options: &[String], multi: bool) -> Result<Poll, &'static str> {
    use proto::limits::{POLL_OPTIONS, POLL_OPTION_CHARS, POLL_QUESTION_CHARS};
    let question = question.trim();
    if question.is_empty() {
        return Err("Écrivez la question.");
    }
    if question.chars().count() > POLL_QUESTION_CHARS {
        return Err("Question trop longue.");
    }
    let mut kept: Vec<String> = vec![];
    for option in options.iter().map(|o| o.trim()).filter(|o| !o.is_empty()) {
        if option.chars().count() > POLL_OPTION_CHARS {
            return Err("Réponse trop longue.");
        }
        if !kept.iter().any(|k| k.eq_ignore_ascii_case(option)) {
            kept.push(option.to_string());
        }
    }
    if kept.len() < 2 {
        return Err("Il faut au moins deux réponses différentes.");
    }
    if kept.len() > POLL_OPTIONS {
        return Err("10 réponses au plus.");
    }
    Ok(Poll { question: question.to_string(), options: kept, multi, votes: vec![] })
}

/// A vote as counted: known answers only, one unless the poll allows several.
fn clean_vote(poll: &Poll, choices: &[u32]) -> Vec<u32> {
    let mut out: Vec<u32> = choices.iter().copied().filter(|&c| (c as usize) < poll.options.len()).collect();
    out.sort_unstable();
    out.dedup();
    if !poll.multi {
        out.truncate(1);
    }
    out
}

/// The messages of `events` (oldest first), with reactions, edits and deletions applied,
/// and the last pin seen.
pub fn render(events: &[Decoded], members: &[User]) -> (Vec<Message>, Option<PinState>) {
    let mut out: Vec<Message> = vec![];
    let mut index: HashMap<i64, usize> = HashMap::new();
    let mut seen_legacy: HashSet<i64> = HashSet::new();
    let mut pin = None;
    for event in events {
        let sender = person(members, event.sender);
        match &event.body {
            None if event.deleted => {}
            None => {
                // Readable later perhaps (keys arrive over Olm); shown so nothing vanishes.
                index.insert(message_id(event.id), out.len());
                out.push(Message {
                    body: "🔒 Message illisible sur cet appareil".into(),
                    ..bubble(event, sender, &Body::default())
                });
            }
            Some(EventBody { content: Content::Message(body), .. }) => {
                let mut message = bubble(event, sender, body);
                if event.deleted {
                    message = Message { deleted: true, ..bubble(event, message.sender, &Body::default()) };
                }
                index.insert(message.id, out.len());
                out.push(message);
            }
            Some(EventBody {
                content:
                    Content::Imported {
                        legacy_id,
                        sender_id,
                        sender_name,
                        created_at,
                        edited_at,
                        reactions,
                        deleted,
                        body,
                    },
                ..
            }) => {
                if !seen_legacy.insert(*legacy_id) {
                    continue;
                }
                let orig_sender = person_named(members, *sender_id, sender_name);
                let gone = *deleted || event.deleted;
                let empty = Body::default();
                let base = bubble(event, orig_sender, if gone { &empty } else { body });
                let message = Message {
                    created_at: *created_at,
                    edited_at: if gone { None } else { *edited_at },
                    reactions: if gone { vec![] } else { reactions.clone() },
                    deleted: gone,
                    imported: true,
                    ..base
                };
                index.insert(message.id, out.len());
                out.push(message);
            }
            Some(EventBody { content: Content::Edit { target, body, mentions }, .. }) if !event.deleted => {
                if let Some(m) = index.get(target).map(|&i| &mut out[i]) {
                    if m.sender.id == event.sender && !m.deleted {
                        m.body = body.clone();
                        m.mentions = mentions.clone();
                        m.edited_at = Some(event.created_at);
                    }
                }
            }
            Some(EventBody { content: Content::Reaction { target, vote: Some(choices), .. }, .. }) if !event.deleted => {
                if let Some(m) = index.get(target).map(|&i| &mut out[i]).filter(|m| !m.deleted) {
                    if let Some(poll) = m.poll.as_mut() {
                        let choices = clean_vote(poll, choices);
                        poll.votes.retain(|v| v.user_id != event.sender);
                        if !choices.is_empty() {
                            poll.votes.push(PollVote { user_id: event.sender, choices });
                        }
                    }
                }
            }
            Some(EventBody { content: Content::Reaction { target, emoji, .. }, .. }) if !event.deleted => {
                if let Some(m) = index.get(target).map(|&i| &mut out[i]) {
                    m.reactions.retain(|r| r.user_id != event.sender);
                    if let Some(emoji) = emoji.as_ref().filter(|e| proto::REACTIONS.contains(&e.as_str())) {
                        m.reactions.push(Reaction { user_id: event.sender, emoji: emoji.clone() });
                    }
                }
            }
            Some(EventBody { content: Content::Pin { target, by, silent }, .. }) if !event.deleted => {
                let actor_id = by.unwrap_or(event.sender);
                pin = Some(PinState { at: event.created_at, by: actor_id, target: *target });
                if !*silent {
                    // "X a épinglé un message", like the server's lines.
                    let system = match target {
                        Some(t) => SystemEvent::Pinned { message_id: *t },
                        None => SystemEvent::Unpinned,
                    };
                    let actor = person(members, actor_id);
                    out.push(Message { system: Some(system), ..bubble(event, actor, &Body::default()) });
                }
            }
            Some(_) => {}
        }
    }
    // Quotes of deleted messages lose their text.
    let gone: Vec<i64> = out.iter().filter(|m| m.deleted).map(|m| m.id).collect();
    for m in out.iter_mut() {
        if let Some(q) = m.reply.as_mut().filter(|q| gone.contains(&q.id)) {
            q.deleted = true;
            q.body.clear();
        }
    }
    (out, pin)
}

/// The pinned bar's content from a pin state, when its message is loaded.
pub fn pinned(state: &PinState, messages: &[Message], members: &[User]) -> Option<Pinned> {
    let target = state.target?;
    let message = messages.iter().find(|m| m.id == target && !m.deleted && m.system.is_none())?;
    Some(Pinned { message: message.clone(), by: person(members, state.by), at: state.at })
}

/// A copy of `message` to quote in a reply.
pub fn quote(message: &Message) -> Quote {
    let body: String = message.body.chars().take(300).collect();
    Quote {
        id: message.id,
        sender_name: message.sender.display_name.clone(),
        body,
        mime: message.media.as_ref().map(|m| m.mime.clone()),
        deleted: message.deleted,
        sticker: message.sticker,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: i64, sender: i64, content: Content) -> Decoded {
        Decoded {
            id,
            conversation_id: 1,
            created_at: id * 1000,
            sender,
            body: Some(EventBody { uid: format!("u{id}"), content }),
            deleted: false,
        }
    }

    fn text(body: &str) -> Content {
        Content::Message(Body { body: body.into(), ..Default::default() })
    }

    #[test]
    fn edits_reactions_and_pins_apply() {
        let members = vec![User { id: 1, display_name: "A".into(), ..Default::default() }];
        let first = message_id(1);
        let events = vec![
            event(1, 1, text("salut")),
            event(2, 1, Content::Edit { target: first, body: "bonjour".into(), mentions: vec![] }),
            // Someone else cannot edit it.
            event(3, 2, Content::Edit { target: first, body: "piraté".into(), mentions: vec![] }),
            event(4, 2, Content::Reaction { target: first, emoji: Some(proto::LIKE.into()), vote: None }),
            event(5, 2, Content::Reaction { target: first, emoji: Some("pas un emoji".into()), vote: None }),
            event(6, 1, Content::Pin { target: Some(first), by: None, silent: false }),
        ];
        let (messages, pin) = render(&events, &members);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].body, "bonjour");
        assert_eq!(messages[0].edited_at, Some(2000));
        assert!(messages[0].reactions.is_empty(), "the invalid emoji took the like back");
        assert_eq!(messages[1].system, Some(SystemEvent::Pinned { message_id: first }));
        let pin = pin.unwrap();
        assert_eq!(pinned(&pin, &messages, &members).unwrap().message.id, first);
        assert_eq!(person(&members, 2).display_name, "Ancien membre");
    }

    #[test]
    fn polls_count_each_members_last_vote() {
        let members = vec![User { id: 1, display_name: "A".into(), ..Default::default() }];
        let poll = clean_poll(" Où ? ", &["Plage".into(), " ".into(), "plage".into(), "Montagne".into()], false).unwrap();
        assert_eq!(poll.options, vec!["Plage".to_string(), "Montagne".to_string()], "trimmed, blanks and duplicates dropped");
        assert!(clean_poll("Q", &["seule".into()], false).is_err());
        let target = message_id(1);
        let vote = |choices: Vec<u32>| Content::Reaction { target, emoji: None, vote: Some(choices) };
        let events = vec![
            event(1, 1, Content::Message(Body { body: "📊 Où ?".into(), poll: Some(poll), ..Default::default() })),
            event(2, 1, vote(vec![0])),
            event(3, 2, vote(vec![1, 0])),
            // Changed mind; then an answer that does not exist.
            event(4, 1, vote(vec![1])),
            event(5, 3, vote(vec![7])),
            // A real reaction is still a reaction.
            event(6, 2, Content::Reaction { target, emoji: Some(proto::LIKE.into()), vote: None }),
        ];
        let (messages, _) = render(&events, &members);
        assert_eq!(messages.len(), 1);
        let votes = &messages[0].poll.as_ref().unwrap().votes;
        assert_eq!(votes.len(), 2);
        assert!(votes.iter().all(|v| v.choices == vec![1] || v.choices == vec![0]), "one answer each: {votes:?}");
        assert_eq!(votes.iter().find(|v| v.user_id == 1).unwrap().choices, vec![1]);
        assert_eq!(messages[0].reactions.len(), 1);
        // Old apps read a poll as a plain message.
        let json = serde_json::to_string(&events[0].body.as_ref().unwrap().content).unwrap();
        assert!(json.contains(r#""body":"📊 Où ?""#) && json.contains(r#""poll":"#));
        assert!(!Content::Message(Body { call: Some(CallLog { duration_ms: 5, ..Default::default() }), ..Default::default() }).counts());
    }

    #[test]
    fn content_json_is_stable() {
        let json = serde_json::to_string(&EventBody { uid: "x".into(), content: text("hi") }).unwrap();
        assert_eq!(json, r#"{"uid":"x","content":{"type":"message","body":"hi","media":null,"sticker":false,"reply":null,"track":null,"layers":[],"note":null,"temp_file":null,"mentions":[]}}"#);
        let back: EventBody = serde_json::from_str(r#"{"uid":"x","content":{"type":"message","body":"hi"}}"#).unwrap();
        assert_eq!(back.content, text("hi"));
    }

    #[test]
    fn imported_messages_preserve_sender_time_and_dedup() {
        let members = vec![User { id: 1, display_name: "Alice".into(), ..Default::default() }];
        let imp = Content::Imported {
            legacy_id: 42,
            sender_id: 2,
            sender_name: "Bob".into(),
            created_at: 123_456,
            edited_at: Some(123_999),
            reactions: vec![Reaction { user_id: 1, emoji: "👍".into() }],
            deleted: false,
            body: Body { body: "ancien".into(), ..Default::default() },
        };
        let target = message_id(10);
        let events = vec![
            event(10, 1, imp.clone()),
            // Duplicate import of the same legacy_id is ignored.
            event(11, 2, imp),
            event(12, 2, Content::Edit { target, body: "ancien édité".into(), mentions: vec![] }),
            event(13, 1, Content::Pin { target: Some(target), by: Some(2), silent: true }),
        ];
        let (messages, pin) = render(&events, &members);
        assert_eq!(messages.len(), 1, "dedup + silent pin produces no extra bubble");
        assert!(messages[0].imported);
        assert_eq!(messages[0].sender.id, 2);
        assert_eq!(messages[0].sender.display_name, "Bob");
        assert_eq!(messages[0].created_at, 123_456);
        assert_eq!(messages[0].body, "ancien édité");
        assert_eq!(messages[0].reactions.len(), 1);
        let pin = pin.unwrap();
        assert_eq!((pin.target, pin.by), (Some(target), 2));
    }
}
