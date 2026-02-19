use dotenv::dotenv;
use serenity::all::{
    ChannelId, CommandDataOptionValue, CommandInteraction, CommandOptionType, Context,
    CreateCommand, CreateCommandOption, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, EventHandler, GatewayIntents, Interaction,
    MessageId, MessageReference, MessageReferenceKind, Permissions, Reaction, ReactionType,
    Ready,
};
use serenity::async_trait;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::Mutex;

const CONFIG_PATH: &str = "bot_config.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BotConfig {
    #[serde(default)]
    post_channel_id: Option<u64>,
    #[serde(default)]
    reaction_source_channel_ids: Vec<u64>,
    #[serde(default = "default_react_threshold")]
    react_threshold: u64,
}

fn default_react_threshold() -> u64 {
    4
}

impl Default for BotConfig {
    fn default() -> Self {
        Self {
            post_channel_id: None,
            reaction_source_channel_ids: Vec::new(),
            react_threshold: 4,
        }
    }
}

fn load_or_create_config() -> BotConfig {
    if !Path::new(CONFIG_PATH).exists() {
        let default_config = BotConfig::default();
        save_config(&default_config);
        return default_config;
    }

    let content = fs::read_to_string(CONFIG_PATH).unwrap_or_default();
    if content.trim().is_empty() {
        let default_config = BotConfig::default();
        save_config(&default_config);
        return default_config;
    }

    serde_json::from_str(&content).unwrap_or_else(|_| {
        let default_config = BotConfig::default();
        save_config(&default_config);
        default_config
    })
}

fn save_config(config: &BotConfig) {
    let json = serde_json::to_string_pretty(config).expect("Failed to serialize config");
    fs::write(CONFIG_PATH, json).expect("Failed to write config file");
}

struct Handler {
    posted_map: Arc<Mutex<std::collections::HashSet<MessageId>>>,
    config: Arc<Mutex<BotConfig>>,
}

const MESSAGE_TIME_PASSED_THRESHOLD: u64 = 3;

fn is_agree_emoji(emoji: &ReactionType) -> bool {
    match emoji {
        ReactionType::Unicode(emoji) if emoji == "🔥" => true,
        _ => false,
    }
}

fn parse_channel_ids(input: &str) -> Vec<u64> {
    input
        .split(|character: char| character.is_whitespace() || character == ',')
        .filter_map(|value| {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return None;
            }

            let numeric = trimmed.trim_start_matches("<#").trim_end_matches('>');
            numeric.parse::<u64>().ok()
        })
        .collect()
}

async fn reply_ephemeral(
    ctx: &Context,
    command: &CommandInteraction,
    content: impl Into<String>,
) {
    let _ = command
        .create_response(
            &ctx.http,
            CreateInteractionResponse::Message(
                CreateInteractionResponseMessage::new()
                    .content(content.into())
                    .ephemeral(true),
            ),
        )
        .await;
}

fn create_commands() -> Vec<CreateCommand> {
    vec![
        CreateCommand::new("setpostchannel")
            .description("Set the channel where approved posts are forwarded")
            .add_option(
                CreateCommandOption::new(
                    CommandOptionType::Channel,
                    "channel",
                    "Channel to post forwarded clips into",
                )
                .required(true),
            ),
        CreateCommand::new("setsourcechannels")
            .description("Set channels that the bot listens to for 🔥 reactions")
            .add_option(
                CreateCommandOption::new(
                    CommandOptionType::String,
                    "channel_ids",
                    "Space/comma-separated channel IDs or channel mentions",
                )
                .required(true),
            ),
        CreateCommand::new("setreacts")
            .description("Set how many 🔥 reactions are needed")
            .add_option(
                CreateCommandOption::new(
                    CommandOptionType::Integer,
                    "count",
                    "Required number of 🔥 reactions",
                )
                .required(true)
                .min_int_value(1),
            ),
            CreateCommand::new("showconfig").description("Show current bot configuration"),
    ]
}

#[async_trait]
impl EventHandler for Handler {
    async fn ready(&self, ctx: Context, ready: Ready) {
        for status in ready.guilds {
            if let Err(error) = status.id.set_commands(&ctx.http, create_commands()).await {
                println!("Failed to register commands for guild {}: {error}", status.id);
            }
        }
    }

    async fn interaction_create(&self, ctx: Context, interaction: Interaction) {
        let Interaction::Command(command) = interaction else {
            return;
        };

        let Some(_guild_id) = command.guild_id else {
            reply_ephemeral(
                &ctx,
                &command,
                "This command can only be used inside a server.",
            )
            .await;
            return;
        };

        let is_admin = command
            .member
            .as_ref()
            .and_then(|member| member.permissions)
            .map(|permissions| permissions.contains(Permissions::ADMINISTRATOR))
            .unwrap_or(false);

        if !is_admin {
            reply_ephemeral(
                &ctx,
                &command,
                "Only users with Administrator permission can change bot configuration.",
            )
            .await;
            return;
        }

        match command.data.name.as_str() {
            "setpostchannel" => {
                let Some(CommandDataOptionValue::Channel(channel_id)) =
                    command.data.options.first().map(|option| &option.value)
                else {
                    reply_ephemeral(&ctx, &command, "Missing required channel option.").await;
                    return;
                };

                let mut config = self.config.lock().await;
                config.post_channel_id = Some(channel_id.get());
                save_config(&config);

                reply_ephemeral(
                    &ctx,
                    &command,
                    format!("Post channel set to <#{}>", channel_id.get()),
                )
                .await;
            }
            "setsourcechannels" => {
                let Some(CommandDataOptionValue::String(raw_channel_ids)) =
                    command.data.options.first().map(|option| &option.value)
                else {
                    reply_ephemeral(&ctx, &command, "Missing channel_ids value.").await;
                    return;
                };

                let channel_ids = parse_channel_ids(raw_channel_ids);
                if channel_ids.is_empty() {
                    reply_ephemeral(
                        &ctx,
                        &command,
                        "No valid channel IDs found. Use IDs or mentions separated by spaces/commas.",
                    )
                    .await;
                    return;
                }

                let mut config = self.config.lock().await;
                config.reaction_source_channel_ids = channel_ids;
                save_config(&config);

                reply_ephemeral(
                    &ctx,
                    &command,
                    format!(
                        "Reaction source channels set to: {}",
                        config
                            .reaction_source_channel_ids
                            .iter()
                            .map(|id| format!("<#{}>", id))
                            .collect::<Vec<String>>()
                            .join(", ")
                    ),
                )
                .await;
            }
            "setreacts" => {
                let Some(CommandDataOptionValue::Integer(value)) =
                    command.data.options.first().map(|option| &option.value)
                else {
                    reply_ephemeral(&ctx, &command, "Missing count value.").await;
                    return;
                };

                let threshold = if *value > 0 { *value as u64 } else { 1 };
                let mut config = self.config.lock().await;
                config.react_threshold = threshold;
                save_config(&config);

                reply_ephemeral(
                    &ctx,
                    &command,
                    format!("Reaction threshold set to {}", threshold),
                )
                .await;
            }
            "showconfig" => {
                let config = self.config.lock().await.clone();
                let post_channel_display = config
                    .post_channel_id
                    .map(|id| format!("<#{}>", id))
                    .unwrap_or_else(|| "Not set".to_string());

                let source_channels_display = if config.reaction_source_channel_ids.is_empty() {
                    "None set".to_string()
                } else {
                    config
                        .reaction_source_channel_ids
                        .iter()
                        .map(|id| format!("<#{}>", id))
                        .collect::<Vec<String>>()
                        .join(", ")
                };

                reply_ephemeral(
                    &ctx,
                    &command,
                    format!(
                        "Post channel: {}\nReaction source channels: {}\nReaction threshold: {}",
                        post_channel_display, source_channels_display, config.react_threshold
                    ),
                )
                .await;
            }
            _ => {
                reply_ephemeral(&ctx, &command, "Unknown command.").await;
            }
        }
    }

    async fn reaction_add(&self, ctx: Context, reaction: Reaction) {
        if !is_agree_emoji(&reaction.emoji) {
            return;
        }

        let config = self.config.lock().await.clone();
        let Some(post_channel_id) = config.post_channel_id else {
            return;
        };
        if config.reaction_source_channel_ids.is_empty() {
            return;
        }
        if !config
            .reaction_source_channel_ids
            .contains(&reaction.channel_id.get())
        {
            return;
        }

        println!("Valid reaction added!");
        let reactions = reaction.message(&ctx).await.unwrap().reactions;
        let reaction_count: u64 = reactions
            .iter()
            .filter(|react| is_agree_emoji(&react.reaction_type))
            .map(|react| react.count)
            .sum();

        println!("Reaction from {}", reaction.user_id.unwrap());
        println!("Count of {}", reaction_count);
        if reaction_count >= config.react_threshold {
            println!("Hit threshold, forwarding now");
            let message = reaction.message(&ctx).await.unwrap();

            if message
                .timestamp
                .checked_add_days(chrono::naive::Days::new(MESSAGE_TIME_PASSED_THRESHOLD))
                .unwrap()
                < chrono::Utc::now()
            {
                return;
            }

            let mut posted = self.posted_map.lock().await;
            if posted.contains(&reaction.message_id) {
                return;
            }
            posted.insert(reaction.message_id);

            let channel_id = ChannelId::new(post_channel_id);
            if channel_id.get() == reaction.channel_id.get() {
                return;
            }

            println!("About to send message!");
            channel_id
                .send_message(
                    &ctx.http,
                    CreateMessage::new().reference_message(
                        MessageReference::new(MessageReferenceKind::Forward, message.channel_id)
                            .message_id(message.id)
                            .guild_id(reaction.guild_id.unwrap())
                            .fail_if_not_exists(true),
                    ),
                )
                .await
                .unwrap();
        }
    }
}
#[tokio::main]
async fn main() {
    dotenv().ok();
    let token = env::var("TOKEN").expect("Expected a token in the environment");
    let intents = GatewayIntents::GUILD_MESSAGES
        | GatewayIntents::GUILD_MESSAGE_REACTIONS
        | GatewayIntents::MESSAGE_CONTENT;

    let handler = Handler {
        posted_map: Arc::new(Mutex::new(std::collections::HashSet::new())),
        config: Arc::new(Mutex::new(load_or_create_config())),
    };

    let mut client = serenity::Client::builder(&token, intents)
        .event_handler(handler)
        .await
        .expect("Error creating client");

    if let Err(why) = client.start().await {
        println!("Client error: {:?}", why);
    }
}