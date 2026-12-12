//! The command tree.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use clap_complete::Shell;
use pk_cli_config::profile::command::ProfilesCommand;
use pk_cli_config::profile::ProfileArg;
use pk_cli_core::CommonArgs;
use pk_cli_selfupdate::SelfUpdateArgs;

/// Buffer's public API from the command line: the channels, media uploads,
/// and posts Buffer publishes on its own, TikTok included. Unofficial; not
/// affiliated with or endorsed by Buffer.
///
/// Every command that touches a Buffer account needs `--profile <NAME>`:
/// there is no default profile. `bfr profiles list` names them.
#[derive(Parser, Debug)]
#[command(name = "bfr", version, long_version = pk_cli_core::version!(), long_about = None)]
pub struct Cli {
    #[command(flatten)]
    pub common: CommonArgs,

    #[command(flatten)]
    pub profile: ProfileArg,

    /// The Buffer organization to act in, within the profile's account
    /// (default: the profile's `organization` setting, which `auth login`
    /// sets when the key reaches one). BFR_ORG is read only under a named
    /// --profile; it never picks one.
    #[arg(long, global = true, value_name = "ORG_ID", env = "BFR_ORG")]
    pub org: Option<String>,

    /// Config file location (default ~/.config/bfr/config.json).
    #[arg(long, global = true, value_name = "PATH", env = "BFR_CONFIG")]
    pub config: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// The profiles (one Buffer account each) this machine keeps: list, add,
    /// rename, remove, adopt, and what is left for none of them (leftovers).
    /// Needs no --profile.
    #[command(subcommand)]
    Profiles(ProfilesCommand),
    /// The API key: store it, check it, remove it.
    #[command(subcommand)]
    Auth(AuthCmd),
    /// The account the key belongs to and its organizations (account/v1).
    Account,
    /// The channels (connected social accounts) of the organization.
    #[command(subcommand)]
    Channels(ChannelsCmd),
    /// Media uploaded to Buffer, which posts attach by asset id.
    #[command(subcommand)]
    Media(MediaCmd),
    /// Create, read and delete posts that Buffer publishes.
    #[command(subcommand)]
    Posts(PostsCmd),
    /// What is left of Buffer's request limits: one request (rate-limits/v1).
    Limits,
    /// One GraphQL operation with the key:
    /// `bfr --profile <NAME> api --query '{ account { id } }'`. A mutation
    /// asks first unless --force.
    Api(ApiCmd),
    /// Non-secret settings, per profile: organization.
    #[command(subcommand)]
    Config(ConfigCmd),
    /// Update to the latest release from GitHub.
    SelfUpdate(SelfUpdateArgs),
    /// Print a shell completion script.
    Completions { shell: Shell },
    /// Machine-readable capability discovery (cli-info/v1).
    Info,
}

#[derive(Subcommand, Debug)]
pub enum AuthCmd {
    /// Store the API key from https://publish.buffer.com/settings/api, read
    /// from standard input (--stdin), an environment variable (--from-env)
    /// or a hidden prompt, after Buffer accepts it.
    Login(LoginCmd),
    /// Whether the profile has a key stored (auth-status/v1). Reads no
    /// keychain item;
    /// --check also asks Buffer whether it accepts the key.
    Status(StatusArgs),
    /// Remove the profile's stored key; --forget also removes its settings,
    /// and the vault's key once the vault is empty.
    Logout(pk_cli_auth::LogoutArgs),
    /// Store a key without checking it with Buffer (--stdin or --from-env).
    SetCredential(pk_cli_auth::SetCredentialArgs),
    /// Read the vault's key from the keychain past every cache and say
    /// whether macOS had to ask (auth-key/v1). The first command to run after
    /// an install, with someone at the screen.
    Key(pk_cli_auth::KeyArgs),
}

#[derive(Args, Debug)]
pub struct LoginCmd {
    #[command(flatten)]
    pub login: pk_cli_auth::LoginArgs,
}

#[derive(Args, Debug)]
pub struct StatusArgs {
    /// Also ask Buffer whether it accepts the key: one request, which reads
    /// the keychain.
    #[arg(long)]
    pub check: bool,
}

#[derive(Subcommand, Debug)]
pub enum ChannelsCmd {
    /// The organization's channels, with how each may publish
    /// (channel-list/v1).
    #[command(visible_alias = "ls")]
    List,
    /// One channel, by id or by its network's name (`tiktok`) when the
    /// organization has one channel there (channel/v1).
    Get {
        /// A channel id, or a network: tiktok, instagram, youtube, ...
        channel: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum MediaCmd {
    /// Upload a local file to Buffer and print its asset id (asset/v1).
    /// Buffer deletes an asset no post uses within seven days.
    Upload {
        /// The file: a video (mp4, mov, m4v, avi, webm) of up to 1 GB.
        file: PathBuf,
    },
    /// Assets by id, with whether each is ready to attach (asset-list/v1).
    Get {
        /// Asset ids, as `media upload` printed them.
        #[arg(required = true)]
        ids: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum PostsCmd {
    /// Upload a video and create a post that Buffer publishes itself, at
    /// --at or in the channel's next queue slot (post-create/v1). Refuses a
    /// channel that takes only reminder (notification) posts. Asks first
    /// unless --force.
    Create(Box<CreateArgs>),
    /// One post with its status, and the link to it once sent (post/v1).
    Get(GetArgs),
    /// A channel's posts, newest first (post-list/v1).
    #[command(visible_alias = "ls")]
    List(ListArgs),
    /// Add the records of a post history no profile has to this profile's:
    /// one a lost config left, or history.json, which none has adopted
    /// (post-history-recovered/v1). Only those of the key's own channels,
    /// which it asks Buffer for. The other file stays.
    Recover {
        /// The storage name `profiles leftovers` lists, or the file's name.
        #[arg(value_name = "STORAGE_NAME|FILE")]
        from: String,
    },
    /// Delete a post from Buffer; one already sent stays on the network.
    /// Asks first unless --force.
    Delete {
        /// The post's id.
        id: String,
        /// Delete without asking.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Args, Debug)]
pub struct CreateArgs {
    /// The channel: its id, or its network (`tiktok`) when the organization
    /// has one channel there.
    #[arg(long, value_name = "ID|SERVICE")]
    pub channel: String,
    /// The video: mp4, mov, m4v, avi or webm, up to 1 GB.
    #[arg(long, value_name = "FILE")]
    pub video: PathBuf,
    /// Read the caption from a file (2,200 characters at most on TikTok).
    #[arg(long, value_name = "FILE", required_unless_present = "caption")]
    pub caption_file: Option<PathBuf>,
    /// The caption as text.
    #[arg(long, value_name = "TEXT", conflicts_with = "caption_file")]
    pub caption: Option<String>,
    /// When Buffer publishes it, RFC 3339 with a zone
    /// (2026-12-24T18:00:00Z). Without it, the post takes the queue's next
    /// slot.
    #[arg(long, value_name = "RFC3339")]
    pub at: Option<String>,
    /// The video frame to use as the cover, in milliseconds from the start
    /// (Instagram, TikTok and Pinterest).
    #[arg(long, value_name = "MS")]
    pub thumbnail_ms: Option<u32>,
    /// TikTok: label it as AI-generated.
    #[arg(long)]
    pub ai_generated: bool,
    /// TikTok: it promotes your own brand or business ("Promotional
    /// content").
    #[arg(long)]
    pub your_brand: bool,
    /// TikTok: a paid partnership with another brand ("Paid partnership").
    #[arg(long)]
    pub branded_content: bool,
    /// Send a video this machine already sent to this channel, also when
    /// only a history no profile has says so.
    #[arg(long)]
    pub again: bool,
    /// Resolve the channel and check everything, without uploading or
    /// creating anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Create it without asking.
    #[arg(long)]
    pub force: bool,
}

#[derive(Args, Debug)]
pub struct GetArgs {
    /// The post's id.
    #[arg(required_unless_present = "video", conflicts_with = "video")]
    pub id: Option<String>,
    /// The video file `posts create` sent, instead of the post's id: found
    /// through this machine's history.
    #[arg(long, value_name = "FILE")]
    pub video: Option<PathBuf>,
    /// With --video, the channel it was sent to (when it went to more than
    /// one).
    #[arg(long, value_name = "ID|SERVICE", requires = "video")]
    pub channel: Option<String>,
}

#[derive(Args, Debug)]
pub struct ListArgs {
    /// The channel: its id, or its network (`tiktok`).
    #[arg(long, value_name = "ID|SERVICE")]
    pub channel: String,
    /// Only these statuses, comma-separated: scheduled, sending, sent,
    /// error, draft, needs_approval (default: scheduled, sending, sent,
    /// error).
    #[arg(long, value_name = "LIST", value_delimiter = ',')]
    pub status: Vec<String>,
    /// How many posts, 1 to 100.
    #[arg(long, value_name = "N", default_value_t = 20)]
    pub limit: u32,
    /// Continue after a list that answered a `next_cursor`.
    #[arg(long, value_name = "CURSOR")]
    pub cursor: Option<String>,
}

#[derive(Args, Debug)]
pub struct ApiCmd {
    /// The GraphQL document.
    #[arg(
        long,
        value_name = "GRAPHQL",
        required_unless_present = "query_file",
        conflicts_with = "query_file"
    )]
    pub query: Option<String>,
    /// Read the GraphQL document from a file.
    #[arg(long, value_name = "FILE")]
    pub query_file: Option<PathBuf>,
    /// The variables, as a JSON object.
    #[arg(long, value_name = "JSON")]
    pub variables: Option<String>,
    /// Send a mutation without asking.
    #[arg(long)]
    pub force: bool,
}

#[derive(Subcommand, Debug)]
pub enum ConfigCmd {
    /// Print the resolved config file path. Needs no --profile.
    Path,
    /// Show the whole file (config-file/v1), or with --profile that
    /// profile's settings (profile-settings/v1).
    Show,
    /// Set one of the profile's settings: organization.
    Set { key: String, value: String },
    /// Remove one of the profile's settings.
    Unset { key: String },
}
