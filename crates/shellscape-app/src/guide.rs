//! Guided forms for common commands (ssh, scp, tar, docker run, git,
//! find): fill in a few fields, see the command being built with every
//! part explained, then put it at the prompt to review and run.
//!
//! Pure data and logic. The form is shown through the command palette
//! (see `palette::Palette::open_form`), one row per field, so it needs
//! nothing new from the renderer.

/// Palette id prefix of the template list rows (`guide:ssh`).
pub const PREFIX: &str = "guide:";

/// What a field holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Text,
    /// On/off; the value is `"1"` or empty.
    Toggle,
    /// One of these `(value, label)` pairs; the value is the first.
    Choice(&'static [(&'static str, &'static str)]),
}

#[derive(Debug, Clone, Copy)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    /// Shown in the input line while the field is empty.
    pub hint: &'static str,
    pub required: bool,
    pub kind: Kind,
    pub default: &'static str,
}

const fn text(key: &'static str, label: &'static str, hint: &'static str) -> Field {
    Field {
        key,
        label,
        hint,
        required: false,
        kind: Kind::Text,
        default: "",
    }
}

const fn required(key: &'static str, label: &'static str, hint: &'static str) -> Field {
    Field {
        required: true,
        ..text(key, label, hint)
    }
}

const fn toggle(key: &'static str, label: &'static str, hint: &'static str) -> Field {
    Field {
        kind: Kind::Toggle,
        ..text(key, label, hint)
    }
}

const fn choice(
    key: &'static str,
    label: &'static str,
    options: &'static [(&'static str, &'static str)],
) -> Field {
    Field {
        kind: Kind::Choice(options),
        default: options[0].0,
        ..text(key, label, "空格或 ←/→ 切换")
    }
}

/// The values typed so far, by field key.
pub struct Values<'a> {
    fields: &'static [Field],
    values: &'a [String],
}

impl Values<'_> {
    pub fn get(&self, key: &str) -> &str {
        self.fields
            .iter()
            .position(|f| f.key == key)
            .map_or("", |i| self.values[i].trim())
    }

    pub fn on(&self, key: &str) -> bool {
        !self.get(key).is_empty()
    }
}

/// A command being built: its words and what each part means.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Built {
    words: Vec<String>,
    /// `(part of the command, what it does)`.
    pub parts: Vec<(String, String)>,
}

impl Built {
    fn new(program: &str, what: impl Into<String>) -> Self {
        let mut b = Self::default();
        b.part(&[program.to_owned()], what);
        b
    }

    /// Append already-quoted `words` explained as `what`.
    fn part(&mut self, words: &[String], what: impl Into<String>) {
        self.parts.push((words.join(" "), what.into()));
        self.words.extend(words.iter().cloned());
    }

    /// An option followed by a (quoted) value.
    fn opt(&mut self, flag: &str, value: &str, what: impl Into<String>) {
        self.part(&[flag.to_owned(), quote(value)], what);
    }

    /// Chain another command with `&&` (runs only if this one worked).
    fn then(&mut self, next: Built) {
        self.words.push("&&".into());
        self.parts
            .push(("&&".into(), "前一步成功后才执行下一步".into()));
        self.words.extend(next.words);
        self.parts.extend(next.parts);
    }

    pub fn command(&self) -> String {
        self.words.join(" ")
    }
}

#[derive(Debug)]
pub struct Template {
    pub id: &'static str,
    /// Command name shown first (`ssh`, `docker run`).
    pub name: &'static str,
    pub title: &'static str,
    pub keywords: &'static str,
    /// What the user may have typed at the prompt for this form to be the
    /// one meant (`git clone`).
    pub typed: &'static [&'static str],
    pub fields: &'static [Field],
    /// The command, or what is wrong with the values.
    build: fn(&Values) -> Result<Built, String>,
}

impl Template {
    pub fn build(&self, values: &[String]) -> Result<Built, String> {
        let missing: Vec<&str> = self
            .fields
            .iter()
            .zip(values)
            .filter(|(f, v)| f.required && v.trim().is_empty())
            .map(|(f, _)| f.label)
            .collect();
        if !missing.is_empty() {
            return Err(format!("还要填写：{}", missing.join("、")));
        }
        (self.build)(&Values {
            fields: self.fields,
            values,
        })
    }
}

pub static TEMPLATES: &[Template] = &[
    Template {
        id: "ssh",
        name: "ssh",
        title: "登录远程服务器",
        keywords: "ssh login remote server connect 登录 远程 服务器 连接 跳板机 端口转发",
        typed: &["ssh"],
        fields: &[
            required("host", "主机", "主机名、IP 或 ~/.ssh/config 里的别名"),
            text("user", "用户名", "留空则用本机用户名或 config 里的设置"),
            text("port", "端口", "留空为 22"),
            text("key", "私钥文件", "例如 ~/.ssh/id_ed25519，留空自动选择"),
            text("jump", "跳板机", "先登录这台再转到目标，例如 user@bastion"),
            text(
                "forward",
                "端口转发",
                "本机端口:目标主机:目标端口，例如 8080:localhost:80",
            ),
            text(
                "command",
                "远程命令",
                "登录后只执行这条命令，留空则打开 shell",
            ),
        ],
        build: build_ssh,
    },
    Template {
        id: "scp",
        name: "scp",
        title: "在本机和服务器之间复制文件",
        keywords: "scp copy upload download transfer file 复制 上传 下载 传文件",
        typed: &["scp"],
        fields: &[
            choice(
                "dir",
                "方向",
                &[
                    ("up", "上传：本机 → 服务器"),
                    ("down", "下载：服务器 → 本机"),
                ],
            ),
            required("local", "本机路径", "要上传的文件，或下载后存放的位置"),
            required("host", "主机", "主机名、IP 或 ~/.ssh/config 里的别名"),
            required("remote", "服务器路径", "例如 /tmp/ 或 ~/backup.tar.gz"),
            text("user", "用户名", "留空则用本机用户名或 config 里的设置"),
            text("port", "端口", "留空为 22"),
            toggle("recursive", "整个文件夹", "复制文件夹及其所有内容"),
        ],
        build: build_scp,
    },
    Template {
        id: "tar-create",
        name: "tar",
        title: "打包并压缩文件",
        keywords: "tar pack archive compress zip gzip xz backup 打包 压缩 归档 备份",
        typed: &["tar"],
        fields: &[
            required("archive", "压缩包名", "例如 backup.tar.gz"),
            required("files", "要打包的内容", "文件或文件夹，多个用空格分开"),
            choice(
                "compress",
                "压缩方式",
                &[
                    ("auto", "按文件名后缀"),
                    ("gzip", "gzip（.tar.gz）"),
                    ("xz", "xz（.tar.xz，更小更慢）"),
                    ("none", "不压缩（.tar）"),
                ],
            ),
            text(
                "exclude",
                "排除",
                "不打包的文件模式，例如 *.log node_modules",
            ),
            toggle("verbose", "列出每个文件", "打包时显示处理到的文件"),
        ],
        build: build_tar_create,
    },
    Template {
        id: "tar-extract",
        name: "tar",
        title: "解压 .tar / .tar.gz / .tgz",
        keywords: "tar untar extract unpack decompress unzip 解压 解包",
        typed: &["tar"],
        fields: &[
            required("archive", "压缩包", "例如 backup.tar.gz"),
            text(
                "dest",
                "解压到",
                "目标文件夹，不存在会自动创建；留空为当前目录",
            ),
            toggle("list", "只看内容", "列出压缩包里的文件，不解压"),
            toggle("verbose", "列出每个文件", "解压时显示处理到的文件"),
        ],
        build: build_tar_extract,
    },
    Template {
        id: "docker-run",
        name: "docker run",
        title: "启动一个容器",
        keywords: "docker run container image start 容器 镜像 启动 运行",
        typed: &["docker run", "docker"],
        fields: &[
            required("image", "镜像", "例如 nginx:latest"),
            text("name", "容器名", "留空则随机生成"),
            text(
                "ports",
                "端口映射",
                "本机端口:容器端口，多个用空格分开，例如 8080:80",
            ),
            text(
                "volumes",
                "挂载目录",
                "本机路径:容器路径，例如 ./data:/data",
            ),
            text("env", "环境变量", "KEY=value，多个用空格分开"),
            toggle("detach", "后台运行", "启动后回到提示符，容器在后台继续运行"),
            toggle("rm", "退出后删除", "容器停止时自动删除"),
            toggle("it", "交互终端", "分配终端并保持输入，用于进入 shell"),
            text("command", "容器内命令", "覆盖镜像默认命令，例如 bash"),
        ],
        build: build_docker_run,
    },
    Template {
        id: "git-clone",
        name: "git clone",
        title: "下载一个 Git 仓库",
        keywords: "git clone download repository repo 克隆 仓库 下载",
        typed: &["git clone"],
        fields: &[
            required("url", "仓库地址", "例如 https://github.com/user/repo.git"),
            text("dir", "保存为", "本地文件夹名，留空用仓库名"),
            text("branch", "分支", "留空为默认分支"),
            text(
                "depth",
                "只要最近几次提交",
                "例如 1，下载更快；留空为完整历史",
            ),
            toggle("submodules", "包括子模块", "同时下载子模块"),
        ],
        build: build_git_clone,
    },
    Template {
        id: "git-commit",
        name: "git commit",
        title: "提交改动",
        keywords: "git commit save message push 提交 推送",
        typed: &["git commit"],
        fields: &[
            required("message", "提交说明", "这次改了什么"),
            toggle(
                "all",
                "包括所有改动",
                "自动暂存已跟踪文件的修改和删除（新文件除外）",
            ),
            toggle("amend", "修改上一次提交", "合并进上一次提交，不新建提交"),
            toggle("push", "提交后推送", "成功后执行 git push"),
        ],
        build: build_git_commit,
    },
    Template {
        id: "git-branch",
        name: "git switch -c",
        title: "新建并切换到分支",
        keywords: "git branch new switch checkout create 分支 新建 切换",
        typed: &["git switch", "git checkout", "git branch"],
        fields: &[
            required("name", "分支名", "例如 feature/login"),
            text("from", "基于", "从哪个分支或提交开始，留空为当前位置"),
            toggle("push", "推送到远程", "并设置上游，之后 git push 不用再指定"),
        ],
        build: build_git_branch,
    },
    Template {
        id: "find",
        name: "find",
        title: "按名称、类型、时间或大小找文件",
        keywords: "find search locate file files name size 查找 搜索 文件",
        typed: &["find"],
        fields: &[
            text("dir", "在哪里找", "留空为当前目录"),
            text("name", "名称", "可用通配符，例如 *.log"),
            choice(
                "type",
                "类型",
                &[("any", "全部"), ("f", "只要文件"), ("d", "只要文件夹")],
            ),
            text("days", "最近几天内修改过", "例如 7"),
            text("size", "大于", "例如 100M、1G、500k"),
            toggle("nocase", "名称不分大小写", "例如 *.jpg 也匹配 PHOTO.JPG"),
        ],
        build: build_find,
    },
];

pub fn template(id: &str) -> Option<&'static Template> {
    TEMPLATES.iter().find(|t| t.id == id)
}

/// The template list for the palette.
pub fn items() -> Vec<crate::palette::Item> {
    TEMPLATES
        .iter()
        .map(|t| crate::palette::Item {
            id: format!("{PREFIX}{}", t.id),
            label: format!("{}：{}", t.name, t.title),
            keywords: t.keywords.into(),
            hint: None,
        })
        .collect()
}

/// The template the command typed at the prompt is the start of: the
/// longest `typed` prefix wins (`docker run` over `docker`); a bare
/// `tar` opens the first tar form.
pub fn for_input(input: &str) -> Option<&'static Template> {
    let words: Vec<&str> = input.split_whitespace().collect();
    if words.is_empty() {
        return None;
    }
    // `tar -xzf` / `tar xf`: the extract form.
    if words[0] == "tar"
        && words
            .get(1)
            .is_some_and(|w| !w.starts_with("--") && w.contains(['x', 't']))
    {
        return template("tar-extract");
    }
    let typed = words.join(" ");
    // Reversed so that, of equally long matches, the first form wins.
    TEMPLATES
        .iter()
        .rev()
        .flat_map(|t| t.typed.iter().map(move |p| (t, *p)))
        .filter(|(_, p)| typed == *p || typed.starts_with(&format!("{p} ")))
        .max_by_key(|(_, p)| p.len())
        .map(|(t, _)| t)
}

// --- builders

fn port(value: &str) -> Result<Option<u16>, String> {
    if value.is_empty() {
        return Ok(None);
    }
    match value.parse::<u16>() {
        Ok(p) if p > 0 => Ok(Some(p)),
        _ => Err(format!("端口要填 1–65535 的数字（现在是 {value}）")),
    }
}

fn number(value: &str, label: &str) -> Result<Option<u32>, String> {
    if value.is_empty() {
        return Ok(None);
    }
    value
        .parse::<u32>()
        .map(Some)
        .map_err(|_| format!("{label}要填数字（现在是 {value}）"))
}

fn user_host(user: &str, host: &str) -> String {
    if user.is_empty() {
        host.to_owned()
    } else {
        format!("{user}@{host}")
    }
}

fn build_ssh(v: &Values) -> Result<Built, String> {
    let mut b = Built::new("ssh", "用 SSH 登录远程服务器");
    if let Some(p) = port(v.get("port"))? {
        b.opt("-p", &p.to_string(), format!("连接端口 {p}（默认 22）"));
    }
    if !v.get("key").is_empty() {
        b.opt("-i", v.get("key"), "用这个私钥登录");
    }
    if !v.get("jump").is_empty() {
        b.opt(
            "-J",
            v.get("jump"),
            format!("先经跳板机 {} 中转", v.get("jump")),
        );
    }
    let fwd = v.get("forward");
    if !fwd.is_empty() {
        let what = match fwd.split(':').collect::<Vec<_>>()[..] {
            [local, host, remote] => {
                format!("访问本机 {local} 端口，等于在服务器上访问 {host}:{remote}")
            }
            _ => "端口转发（本机端口:目标主机:目标端口）".to_owned(),
        };
        b.opt("-L", fwd, what);
    }
    let dest = user_host(v.get("user"), v.get("host"));
    let what = if v.get("user").is_empty() {
        format!("登录 {}", v.get("host"))
    } else {
        format!("以用户 {} 登录 {}", v.get("user"), v.get("host"))
    };
    b.part(&[quote(&dest)], what);
    if !v.get("command").is_empty() {
        b.part(
            &[quote(v.get("command"))],
            "在服务器上执行这条命令，执行完就断开",
        );
    }
    Ok(b)
}

fn build_scp(v: &Values) -> Result<Built, String> {
    let mut b = Built::new("scp", "通过 SSH 复制文件");
    if v.on("recursive") {
        b.part(&["-r".into()], "复制整个文件夹（含子文件夹）");
    }
    if let Some(p) = port(v.get("port"))? {
        b.opt(
            "-P",
            &p.to_string(),
            format!("连接端口 {p}（scp 用大写 -P）"),
        );
    }
    let remote = format!(
        "{}:{}",
        user_host(v.get("user"), v.get("host")),
        v.get("remote")
    );
    let local = v.get("local");
    if v.get("dir") == "down" {
        b.part(&[quote(&remote)], format!("从服务器的 {}", v.get("remote")));
        b.part(&[quote_glob(local)], format!("复制到本机的 {local}"));
    } else {
        b.part(&[quote_glob(local)], format!("把本机的 {local}"));
        b.part(
            &[quote(&remote)],
            format!("复制到服务器的 {}", v.get("remote")),
        );
    }
    Ok(b)
}

/// The tar compression letter for an archive name, if any.
fn compression_for(name: &str) -> Option<(&'static str, &'static str)> {
    let n = name.to_ascii_lowercase();
    if n.ends_with(".tar.gz") || n.ends_with(".tgz") {
        Some(("z", "gzip"))
    } else if n.ends_with(".tar.xz") || n.ends_with(".txz") {
        Some(("J", "xz"))
    } else if n.ends_with(".tar.bz2") || n.ends_with(".tbz2") {
        Some(("j", "bzip2"))
    } else {
        None
    }
}

fn build_tar_create(v: &Values) -> Result<Built, String> {
    let archive = v.get("archive");
    let comp = match v.get("compress") {
        "gzip" => Some(("z", "gzip")),
        "xz" => Some(("J", "xz")),
        "none" => None,
        _ => compression_for(archive),
    };
    let mut flags = String::from("-c");
    let mut what = vec!["c 新建压缩包".to_owned()];
    if let Some((letter, name)) = comp {
        flags.push_str(letter);
        what.push(format!("{letter} 用 {name} 压缩"));
    }
    if v.on("verbose") {
        flags.push('v');
        what.push("v 列出每个文件".into());
    }
    flags.push('f');
    what.push("f 后面跟文件名".into());
    let mut b = Built::new("tar", "打包工具");
    b.part(&[flags], what.join("，"));
    b.part(&[quote(archive)], format!("写到 {archive}"));
    for pat in words(v.get("exclude")) {
        b.part(
            &[format!("--exclude={}", quote(&pat))],
            format!("跳过匹配 {pat} 的文件"),
        );
    }
    let files = words(v.get("files"));
    let quoted: Vec<String> = files.iter().map(|f| quote_glob(f)).collect();
    b.part(&quoted, format!("打包 {}", files.join("、")));
    Ok(b)
}

fn build_tar_extract(v: &Values) -> Result<Built, String> {
    let archive = v.get("archive");
    let dest = v.get("dest");
    let list = v.on("list");
    let mut flags = String::from(if list { "-t" } else { "-x" });
    let mut what = vec![if list { "t 列出内容" } else { "x 解压" }.to_owned()];
    if v.on("verbose") {
        flags.push('v');
        what.push("v 列出每个文件".into());
    }
    flags.push('f');
    what.push("f 后面跟文件名；压缩格式自动识别".into());
    let mut tar = Built::new("tar", "打包工具");
    tar.part(&[flags], what.join("，"));
    tar.part(&[quote(archive)], format!("读取 {archive}"));
    if list || dest.is_empty() {
        return Ok(tar);
    }
    tar.opt("-C", dest, format!("解压到 {dest}"));
    let mut b = Built::new("mkdir", "新建文件夹");
    b.opt("-p", dest, format!("确保 {dest} 存在（已存在也不报错）"));
    b.then(tar);
    Ok(b)
}

fn build_docker_run(v: &Values) -> Result<Built, String> {
    let mut b = Built::default();
    b.part(&["docker".into(), "run".into()], "用镜像新建并启动一个容器");
    if v.on("detach") {
        b.part(&["-d".into()], "后台运行，打印容器 ID 后回到提示符");
    }
    if v.on("it") {
        b.part(&["-it".into()], "分配终端并保持输入，可以交互");
    }
    if v.on("rm") {
        b.part(&["--rm".into()], "容器退出后自动删除");
    }
    if !v.get("name").is_empty() {
        b.opt("--name", v.get("name"), format!("容器叫 {}", v.get("name")));
    }
    let ports = v.get("ports").replace(['，', ','], " ");
    for p in words(&ports) {
        let what = match p.rsplit_once(':') {
            Some((host, container)) => {
                format!("本机 {host} 端口转到容器的 {container} 端口")
            }
            None => format!("容器的 {p} 端口映射到本机同一端口"),
        };
        b.opt("-p", &p, what);
    }
    for vol in words(v.get("volumes")) {
        let what = match vol.split_once(':') {
            Some((host, inner)) => format!("本机 {host} 挂到容器里的 {inner}"),
            None => format!("在容器的 {vol} 建数据卷"),
        };
        b.opt("-v", &vol, what);
    }
    for e in words(v.get("env")) {
        let key = e.split('=').next().unwrap_or(&e).to_owned();
        b.opt("-e", &e, format!("设置环境变量 {key}"));
    }
    let image = v.get("image");
    b.part(
        &[quote(image)],
        format!("使用镜像 {image}（本地没有会自动下载）"),
    );
    let cmd = words(v.get("command"));
    if !cmd.is_empty() {
        let quoted: Vec<String> = cmd.iter().map(|w| quote(w)).collect();
        b.part(&quoted, "在容器里运行这条命令，代替镜像默认的");
    }
    Ok(b)
}

fn build_git_clone(v: &Values) -> Result<Built, String> {
    let mut b = Built::default();
    b.part(&["git".into(), "clone".into()], "把远程仓库下载到本地");
    if !v.get("branch").is_empty() {
        b.opt(
            "-b",
            v.get("branch"),
            format!("检出分支 {}", v.get("branch")),
        );
    }
    if let Some(n) = number(v.get("depth"), "提交数")? {
        b.opt("--depth", &n.to_string(), format!("只下载最近 {n} 次提交"));
    }
    if v.on("submodules") {
        b.part(&["--recurse-submodules".into()], "同时下载子模块");
    }
    b.part(&[quote(v.get("url"))], "仓库地址");
    if !v.get("dir").is_empty() {
        b.part(
            &[quote(v.get("dir"))],
            format!("保存到文件夹 {}", v.get("dir")),
        );
    }
    Ok(b)
}

fn build_git_commit(v: &Values) -> Result<Built, String> {
    let mut b = Built::default();
    b.part(
        &["git".into(), "commit".into()],
        "把暂存的改动记录为一次提交",
    );
    if v.on("all") {
        b.part(&["-a".into()], "先暂存所有已跟踪文件的改动");
    }
    if v.on("amend") {
        b.part(&["--amend".into()], "改写上一次提交，而不是新建");
    }
    b.opt("-m", v.get("message"), "提交说明");
    if v.on("push") {
        let mut push = Built::default();
        push.part(&["git".into(), "push".into()], "推送到远程仓库");
        if v.on("amend") {
            push.part(
                &["--force-with-lease".into()],
                "上一次提交已被改写，需要强制推送（远程有别人的新提交时会拒绝）",
            );
        }
        b.then(push);
    }
    Ok(b)
}

fn build_git_branch(v: &Values) -> Result<Built, String> {
    let name = v.get("name");
    if name.contains(char::is_whitespace) {
        return Err("分支名不能有空格".into());
    }
    let mut b = Built::default();
    b.part(&["git".into(), "switch".into()], "切换分支");
    b.opt("-c", name, format!("新建分支 {name}"));
    if !v.get("from").is_empty() {
        b.part(
            &[quote(v.get("from"))],
            format!("从 {} 开始", v.get("from")),
        );
    }
    if v.on("push") {
        let mut push = Built::default();
        push.part(&["git".into(), "push".into()], "推送到远程仓库");
        push.part(
            &["-u".into(), "origin".into(), quote(name)],
            "在 origin 上建同名分支并设为上游",
        );
        b.then(push);
    }
    Ok(b)
}

fn build_find(v: &Values) -> Result<Built, String> {
    let dir = match v.get("dir") {
        "" => ".",
        d => d,
    };
    let mut b = Built::new("find", "查找文件");
    b.part(
        &[quote(dir)],
        if dir == "." {
            "从当前目录开始（含子目录）".to_owned()
        } else {
            format!("从 {dir} 开始（含子目录）")
        },
    );
    match v.get("type") {
        "f" => b.part(&["-type".into(), "f".into()], "只要文件"),
        "d" => b.part(&["-type".into(), "d".into()], "只要文件夹"),
        _ => {}
    }
    let name = v.get("name");
    if !name.is_empty() {
        let (flag, what) = if v.on("nocase") {
            ("-iname", format!("名称匹配 {name}，不分大小写"))
        } else {
            ("-name", format!("名称匹配 {name}"))
        };
        b.opt(flag, name, what);
    }
    if let Some(d) = number(v.get("days"), "天数")? {
        b.opt("-mtime", &format!("-{d}"), format!("最近 {d} 天内修改过"));
    }
    let size = v.get("size").trim_start_matches('+');
    if !size.is_empty() {
        let ok = size.trim_end_matches(['k', 'M', 'G', 'c']);
        if ok.is_empty() || !ok.chars().all(|c| c.is_ascii_digit()) {
            return Err(format!("大小要写成数字加单位，例如 100M（现在是 {size}）"));
        }
        b.opt("-size", &format!("+{size}"), format!("大于 {size}"));
    }
    Ok(b)
}

// --- quoting

/// Characters that never need quoting in a POSIX shell (or PowerShell).
fn plain(c: char) -> bool {
    c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c)
}

/// `s` as one shell word: as is when safe, else in single quotes. A
/// leading `~/` stays outside the quotes so it still means home.
pub fn quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(plain) {
        return s.to_owned();
    }
    if let Some(rest) = s.strip_prefix("~/") {
        return if rest.is_empty() {
            "~/".into()
        } else {
            format!("~/{}", quote(rest))
        };
    }
    if s == "~" {
        return s.to_owned();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Like `quote`, but a path with wildcards (`*.txt`) stays unquoted so
/// the shell expands it.
fn quote_glob(s: &str) -> String {
    let glob = s.contains(['*', '?']) && s.chars().all(|c| plain(c) || "*?[]~".contains(c));
    if glob { s.to_owned() } else { quote(s) }
}

/// Split a field into words at spaces, keeping "quoted parts" together.
fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut q: Option<char> = None;
    for c in s.chars() {
        match (q, c) {
            (Some(open), c) if c == open => q = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                q = Some(c);
                in_word = true;
            }
            (None, c) if c.is_whitespace() => {
                if in_word {
                    out.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            (None, c) => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        out.push(cur);
    }
    out
}

// --- the form

/// What Enter (or a click) did.
#[derive(Debug, Clone, PartialEq)]
pub enum Done {
    /// Put the command at the prompt (not run).
    Insert(String),
    Copy(String),
}

/// A row of the form as the palette shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub label: String,
    pub hint: Option<String>,
    /// Can be selected (fields and buttons; not the explanation).
    pub selectable: bool,
}

/// The copy button's offset after the fields (the insert button is 0).
const COPY: usize = 1;

#[derive(Debug, Clone)]
pub struct Form {
    pub template: &'static Template,
    values: Vec<String>,
    /// Field index, or `fields.len()` (insert) / `+ COPY` for the buttons.
    sel: usize,
}

impl Form {
    pub fn new(template: &'static Template) -> Self {
        Self {
            template,
            values: template
                .fields
                .iter()
                .map(|f| f.default.to_owned())
                .collect(),
            sel: 0,
        }
    }

    fn fields(&self) -> &'static [Field] {
        self.template.fields
    }

    fn field(&self) -> Option<&'static Field> {
        self.fields().get(self.sel)
    }

    pub fn built(&self) -> Result<Built, String> {
        self.template.build(&self.values)
    }

    /// The text being edited (the selected text field's value).
    pub fn query(&self) -> &str {
        match self.field() {
            Some(f) if f.kind == Kind::Text => &self.values[self.sel],
            _ => "",
        }
    }

    /// What the input line says while it is empty.
    pub fn placeholder(&self) -> String {
        let title = format!("{}：{}", self.template.name, self.template.title);
        match self.field() {
            Some(f) => format!("{title} · {}：{}", f.label, f.hint),
            None if self.built().is_ok() => {
                format!("{title} · 回车{}，↑ 回去修改", self.button_name())
            }
            None => format!("{title} · ↑ 回去填写"),
        }
    }

    fn button_name(&self) -> &'static str {
        if self.sel == self.fields().len() + COPY {
            "复制命令"
        } else {
            "放到提示符（不会自动运行）"
        }
    }

    /// Type into the selected field. Space flips a toggle or choice.
    pub fn push_str(&mut self, s: &str) {
        let Some(f) = self.field() else { return };
        match f.kind {
            Kind::Text => self.values[self.sel].extend(s.chars().filter(|c| !c.is_control())),
            _ if s == " " => self.cycle(1),
            _ => {}
        }
    }

    pub fn backspace(&mut self) {
        if self.field().is_some_and(|f| f.kind == Kind::Text) {
            self.values[self.sel].pop();
        }
    }

    /// Set the selected field: text as is; toggles from `1/on/yes/是`;
    /// choices by value or label.
    pub fn set(&mut self, s: &str) {
        let Some(f) = self.field() else { return };
        self.values[self.sel] = match f.kind {
            Kind::Text => s.chars().filter(|c| !c.is_control()).collect(),
            Kind::Toggle => {
                let on = matches!(s.trim(), "1" | "on" | "yes" | "true" | "是");
                if on { "1".into() } else { String::new() }
            }
            Kind::Choice(opts) => match opts
                .iter()
                .find(|(v, l)| *v == s.trim() || l.starts_with(s.trim()))
            {
                Some((v, _)) => (*v).into(),
                None => return,
            },
        };
    }

    /// Flip a toggle, or step through a choice's options.
    pub fn cycle(&mut self, delta: isize) {
        let Some(f) = self.field() else { return };
        let v = &mut self.values[self.sel];
        match f.kind {
            Kind::Toggle => {
                *v = if v.is_empty() {
                    "1".into()
                } else {
                    String::new()
                }
            }
            Kind::Choice(opts) => {
                let i = opts.iter().position(|(o, _)| o == v).unwrap_or(0) as isize;
                *v = opts[(i + delta).rem_euclid(opts.len() as isize) as usize]
                    .0
                    .into();
            }
            Kind::Text => {}
        }
    }

    fn last(&self) -> usize {
        self.fields().len() + COPY
    }

    /// Move between fields and buttons (no wrap past the copy button, so
    /// Down at the end stays there).
    pub fn move_by(&mut self, delta: isize) {
        self.sel = (self.sel as isize + delta).clamp(0, self.last() as isize) as usize;
    }

    /// Enter: next field; on a button, its result. If something is
    /// missing, jump to the first empty required field instead.
    pub fn enter(&mut self) -> Option<Done> {
        let n = self.fields().len();
        if self.sel < n {
            self.sel += 1;
            return None;
        }
        match self.built() {
            Ok(b) if self.sel == n + COPY => Some(Done::Copy(b.command())),
            Ok(b) => Some(Done::Insert(b.command())),
            Err(_) => {
                if let Some(i) = self
                    .fields()
                    .iter()
                    .zip(&self.values)
                    .position(|(f, v)| f.required && v.trim().is_empty())
                {
                    self.sel = i;
                }
                None
            }
        }
    }

    /// A click on row `row`: select it; flip a toggle or choice; a button
    /// does what Enter does.
    pub fn click(&mut self, row: usize) -> Option<Done> {
        if row > self.last() {
            return None;
        }
        self.sel = row;
        match self.field() {
            Some(f) if f.kind != Kind::Text => {
                self.cycle(1);
                None
            }
            Some(_) => None,
            None => self.enter(),
        }
    }

    /// Index of the selected row in `rows()`.
    pub fn selected_row(&self) -> usize {
        self.sel
    }

    /// Fields, then the two buttons, then the command explained part by
    /// part.
    pub fn rows(&self) -> Vec<Row> {
        let fields = self.fields();
        let mut rows: Vec<Row> = fields
            .iter()
            .zip(&self.values)
            .map(|(f, v)| {
                let (value, hint) = match f.kind {
                    Kind::Text if v.is_empty() && f.required => ("".into(), Some("必填".into())),
                    Kind::Text if v.is_empty() => ("—".into(), None),
                    Kind::Text => (v.clone(), None),
                    Kind::Toggle => (
                        if v.is_empty() { "☐ 否" } else { "☑ 是" }.into(),
                        Some("空格切换".into()),
                    ),
                    Kind::Choice(opts) => (
                        opts.iter()
                            .find(|(o, _)| o == v)
                            .map_or(v.as_str(), |(_, l)| l)
                            .to_owned(),
                        Some("←/→ 切换".into()),
                    ),
                };
                Row {
                    label: format!("{}：{value}", f.label),
                    hint,
                    selectable: true,
                }
            })
            .collect();
        match self.built() {
            Ok(b) => {
                rows.push(Row {
                    label: format!("▶ {}", b.command()),
                    hint: None,
                    selectable: true,
                });
                rows.push(Row {
                    label: "⧉ 复制命令".into(),
                    hint: None,
                    selectable: true,
                });
                rows.extend(b.parts.into_iter().map(|(part, what)| Row {
                    label: format!("    {part}"),
                    hint: Some(what),
                    selectable: false,
                }));
            }
            Err(e) => {
                rows.push(Row {
                    label: format!("⚠ {e}"),
                    hint: Some("回车去填写".into()),
                    selectable: true,
                });
                rows.push(Row {
                    label: "⧉ 复制命令".into(),
                    hint: None,
                    selectable: true,
                });
            }
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(id: &str, values: &[(&str, &str)]) -> Form {
        let mut f = Form::new(template(id).unwrap());
        for (key, value) in values {
            f.sel = f.fields().iter().position(|x| x.key == *key).unwrap();
            f.set(value);
        }
        f.sel = 0;
        f
    }

    fn cmd(id: &str, values: &[(&str, &str)]) -> String {
        form(id, values).built().unwrap().command()
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("a/b.txt"), "a/b.txt");
        assert_eq!(quote("my file"), "'my file'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        assert_eq!(quote("~/my dir"), "~/'my dir'");
        assert_eq!(quote("~/.ssh/id"), "~/.ssh/id");
        assert_eq!(quote(""), "''");
        assert_eq!(quote("*.log"), "'*.log'");
        assert_eq!(quote_glob("*.log"), "*.log");
        assert_eq!(quote_glob("a b*.log"), "'a b*.log'");
        assert_eq!(quote("$(rm -rf /)"), "'$(rm -rf /)'");
        assert_eq!(words(r#"a "b c"  'd' e"#), ["a", "b c", "d", "e"]);
    }

    #[test]
    fn ssh() {
        assert_eq!(cmd("ssh", &[("host", "example.com")]), "ssh example.com");
        assert_eq!(
            cmd(
                "ssh",
                &[
                    ("host", "web"),
                    ("user", "root"),
                    ("port", "2222"),
                    ("key", "~/.ssh/id_ed25519"),
                    ("jump", "ops@bastion"),
                    ("forward", "8080:localhost:80"),
                    ("command", "uptime && df -h"),
                ]
            ),
            "ssh -p 2222 -i ~/.ssh/id_ed25519 -J ops@bastion -L 8080:localhost:80 root@web 'uptime && df -h'"
        );
        let err = form("ssh", &[("host", "h"), ("port", "abc")]).built();
        assert!(err.unwrap_err().contains("端口"));
        let err = form("ssh", &[]).built().unwrap_err();
        assert_eq!(err, "还要填写：主机");
    }

    #[test]
    fn scp_both_ways() {
        let v = [
            ("local", "report 1.pdf"),
            ("host", "web"),
            ("remote", "/tmp/"),
            ("port", "2200"),
        ];
        assert_eq!(cmd("scp", &v), "scp -P 2200 'report 1.pdf' web:/tmp/");
        let mut v = v.to_vec();
        v.push(("dir", "down"));
        v.push(("user", "me"));
        v.push(("recursive", "1"));
        assert_eq!(cmd("scp", &v), "scp -r -P 2200 me@web:/tmp/ 'report 1.pdf'");
    }

    #[test]
    fn tar() {
        assert_eq!(
            cmd(
                "tar-create",
                &[("archive", "b.tar.gz"), ("files", "src *.md \"my notes\"")]
            ),
            "tar -czf b.tar.gz src *.md 'my notes'"
        );
        assert_eq!(
            cmd(
                "tar-create",
                &[
                    ("archive", "b.tar"),
                    ("files", "."),
                    ("compress", "xz"),
                    ("exclude", "*.log node_modules"),
                    ("verbose", "1"),
                ]
            ),
            "tar -cJvf b.tar --exclude='*.log' --exclude=node_modules ."
        );
        assert_eq!(cmd("tar-extract", &[("archive", "a.tgz")]), "tar -xf a.tgz");
        assert_eq!(
            cmd("tar-extract", &[("archive", "a.tgz"), ("dest", "out dir")]),
            "mkdir -p 'out dir' && tar -xf a.tgz -C 'out dir'"
        );
        assert_eq!(
            cmd(
                "tar-extract",
                &[("archive", "a.tgz"), ("dest", "x"), ("list", "1")]
            ),
            "tar -tf a.tgz"
        );
    }

    #[test]
    fn docker_run() {
        assert_eq!(
            cmd(
                "docker-run",
                &[
                    ("image", "nginx:latest"),
                    ("name", "web"),
                    ("ports", "8080:80，8443:443"),
                    ("volumes", "./site:/usr/share/nginx/html"),
                    ("env", "TZ=Asia/Shanghai \"MSG=hello world\""),
                    ("detach", "1"),
                    ("rm", "1"),
                ]
            ),
            "docker run -d --rm --name web -p 8080:80 -p 8443:443 \
             -v ./site:/usr/share/nginx/html -e TZ=Asia/Shanghai -e 'MSG=hello world' nginx:latest"
        );
        assert_eq!(
            cmd(
                "docker-run",
                &[("image", "ubuntu"), ("it", "是"), ("command", "bash")]
            ),
            "docker run -it ubuntu bash"
        );
    }

    #[test]
    fn git() {
        assert_eq!(
            cmd(
                "git-clone",
                &[
                    ("url", "https://github.com/a/b.git"),
                    ("depth", "1"),
                    ("branch", "dev")
                ]
            ),
            "git clone -b dev --depth 1 https://github.com/a/b.git"
        );
        assert_eq!(
            cmd(
                "git-commit",
                &[
                    ("message", "Fix the \"login\" bug"),
                    ("all", "1"),
                    ("push", "1")
                ]
            ),
            "git commit -a -m 'Fix the \"login\" bug' && git push"
        );
        assert_eq!(
            cmd(
                "git-commit",
                &[("message", "x"), ("amend", "1"), ("push", "1")]
            ),
            "git commit --amend -m x && git push --force-with-lease"
        );
        assert_eq!(
            cmd(
                "git-branch",
                &[("name", "feature/login"), ("from", "main"), ("push", "1")]
            ),
            "git switch -c feature/login main && git push -u origin feature/login"
        );
        assert!(form("git-branch", &[("name", "a b")]).built().is_err());
    }

    #[test]
    fn find() {
        assert_eq!(cmd("find", &[]), "find .");
        assert_eq!(
            cmd(
                "find",
                &[
                    ("dir", "/var/log"),
                    ("name", "*.log"),
                    ("type", "f"),
                    ("days", "7"),
                    ("size", "100M"),
                    ("nocase", "1"),
                ]
            ),
            "find /var/log -type f -iname '*.log' -mtime -7 -size +100M"
        );
        assert!(form("find", &[("size", "big")]).built().is_err());
    }

    #[test]
    fn every_template_builds_with_its_required_fields() {
        for t in TEMPLATES {
            let mut f = Form::new(t);
            for (i, field) in t.fields.iter().enumerate() {
                if field.required {
                    f.values[i] = "x".into();
                }
            }
            let b = f.built().unwrap_or_else(|e| panic!("{}: {e}", t.id));
            assert!(!b.parts.is_empty());
            // The parts, joined, are the command.
            let joined: Vec<String> = b.parts.iter().map(|(p, _)| p.clone()).collect();
            assert_eq!(joined.join(" "), b.command(), "{}", t.id);
        }
    }

    #[test]
    fn typed_command_picks_the_form() {
        assert_eq!(
            for_input("git clone https://x").map(|t| t.id),
            Some("git-clone")
        );
        assert_eq!(for_input("  ssh ").map(|t| t.id), Some("ssh"));
        assert_eq!(for_input("docker run").map(|t| t.id), Some("docker-run"));
        assert_eq!(for_input("docker").map(|t| t.id), Some("docker-run"));
        assert_eq!(for_input("tar").map(|t| t.id), Some("tar-create"));
        assert_eq!(for_input("tar -czf").map(|t| t.id), Some("tar-create"));
        assert_eq!(for_input("tar xf").map(|t| t.id), Some("tar-extract"));
        assert!(for_input("sshfs").is_none());
        assert!(for_input("git").is_none());
        assert!(for_input("").is_none());
    }

    #[test]
    fn typing_enter_and_buttons() {
        let mut f = Form::new(template("ssh").unwrap());
        // Enter on the insert button with the host empty goes back to it.
        f.sel = f.fields().len();
        assert_eq!(f.enter(), None);
        assert_eq!(f.sel, 0);
        f.push_str("exa");
        f.push_str("mple.com\x07");
        f.backspace();
        f.push_str("m");
        assert_eq!(f.query(), "example.com");
        for _ in 0..f.fields().len() {
            assert_eq!(f.enter(), None);
        }
        assert!(f.placeholder().contains("回车放到提示符"));
        assert_eq!(f.enter(), Some(Done::Insert("ssh example.com".into())));
        f.move_by(5);
        assert_eq!(f.enter(), Some(Done::Copy("ssh example.com".into())));
    }

    #[test]
    fn toggles_and_choices() {
        let mut f = Form::new(template("scp").unwrap());
        assert_eq!(f.values[0], "up");
        f.cycle(1);
        assert_eq!(f.values[0], "down");
        f.push_str(" ");
        assert_eq!(f.values[0], "up");
        f.cycle(-1);
        assert_eq!(f.values[0], "down");
        f.set("上传");
        assert_eq!(f.values[0], "up");
        // Clicking the toggle row flips it.
        let toggle = f
            .fields()
            .iter()
            .position(|x| x.key == "recursive")
            .unwrap();
        assert_eq!(f.click(toggle), None);
        assert_eq!(f.values[toggle], "1");
        assert!(f.rows()[toggle].label.contains("☑"));
    }

    #[test]
    fn rows_explain_the_command() {
        let f = form("tar-extract", &[("archive", "a.tgz"), ("dest", "out")]);
        let rows = f.rows();
        let n = f.fields().len();
        assert_eq!(rows[n].label, "▶ mkdir -p out && tar -xf a.tgz -C out");
        assert!(rows[n + 1].selectable);
        assert!(rows[n + 2..].iter().all(|r| !r.selectable));
        assert!(rows.iter().any(|r| r.label.trim() == "-C out"));
        assert_eq!(rows[0].label, "压缩包：a.tgz");
    }
}
