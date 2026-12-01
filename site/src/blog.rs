//! The blog index and articles, from Markdown files with TOML front matter.

use crate::html::{Page, esc};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use std::fmt::Write;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    title: String,
    date: toml::value::Date,
    description: String,
    author: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    draft: bool,
}

struct Post {
    path: String,
    metadata: Metadata,
    body: String,
}

/// Recognize delimiter lines with either Unix or Windows line endings.
fn split_front_matter(source: &str) -> Result<(&str, &str)> {
    let (opener, rest) = source
        .split_once('\n')
        .context("expected +++ front matter")?;
    ensure!(opener.trim_end() == "+++", "expected +++ front matter");

    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "+++" {
            return Ok((&rest[..offset], &rest[offset + line.len()..]));
        }
        offset += line.len();
    }
    bail!("missing closing +++ after front matter")
}

impl Post {
    fn read(path: &Path) -> Result<Self> {
        let slug = path
            .file_stem()
            .and_then(|s| s.to_str())
            .context("expected a UTF-8 filename")?;
        ensure!(
            slug.split('-').all(|part| !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())),
            "use lowercase letters, digits and single hyphens for the post filename"
        );
        let source = fs::read_to_string(path)?;
        let (front_matter, markdown) = split_front_matter(&source)?;
        let metadata: Metadata =
            toml::from_str(front_matter).context("invalid TOML front matter")?;
        ensure!(!metadata.title.trim().is_empty(), "title is empty");
        ensure!(
            !metadata.description.trim().is_empty(),
            "description is empty"
        );
        let body = markdown::to_html_with_options(markdown, &markdown::Options::gfm())
            .map_err(|e| anyhow!("invalid Markdown: {e}"))?;
        Ok(Self {
            path: format!("/blog/{slug}/"),
            metadata,
            body,
        })
    }

    fn byline(&self) -> String {
        let meta = &self.metadata;
        let mut parts = vec![format!(r#"<time datetime="{0}">{0}</time>"#, meta.date)];
        if let Some(author) = &meta.author {
            parts.push(format!("By {}", esc(author)));
        }
        if !meta.tags.is_empty() {
            parts.push(esc(&meta.tags.join(", ")));
        }
        if meta.draft {
            parts.push("<strong>Draft</strong>".to_owned());
        }
        format!(r#"<p class="post-meta">{}</p>"#, parts.join(" · "))
    }
}

fn read_posts(directory: &Path, include_drafts: bool) -> Result<Vec<Post>> {
    let mut posts = Vec::new();
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        // Git and the site's Nix fileset omit empty directories.
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(posts),
        Err(e) => return Err(e).with_context(|| format!("reading {}", directory.display())),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "md") && entry.file_type()?.is_file() {
            let post = Post::read(&path).with_context(|| format!("reading {}", path.display()))?;
            if include_drafts || !post.metadata.draft {
                posts.push(post);
            }
        }
    }
    posts.sort_by(|a, b| {
        b.metadata
            .date
            .cmp(&a.metadata.date)
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(posts)
}

/// `include_drafts` is set only for the local authoring preview.
pub fn pages(directory: &Path, include_drafts: bool) -> Result<Vec<Page>> {
    let mut entries = String::new();
    let mut pages = Vec::new();
    for post in read_posts(directory, include_drafts)? {
        let title = esc(&post.metadata.title);
        let description = esc(&post.metadata.description);
        let byline = post.byline();
        writeln!(
            entries,
            r#"<li class="win"><h2><a href="{}">{title}</a></h2>{byline}<p>{description}</p></li>"#,
            post.path
        )?;
        let body = format!(
            r#"<article class="win focus blog-post"><header>
<a href="/blog/">Sekka blog</a>
<h1>{title}</h1>{byline}
<p class="lead">{description}</p>
</header><div class="post-body">{}</div></article>"#,
            post.body
        );
        pages.push(Page {
            path: post.path,
            title: format!("{} · Sekka blog", post.metadata.title),
            description: post.metadata.description,
            body,
        });
    }
    let header = r#"<header class="win focus blog-index"><h1>Sekka blog</h1>"#;
    let body = if entries.is_empty() {
        format!("{header}<p>No posts have been published yet.</p></header>")
    } else {
        format!(r#"{header}</header><ol class="blog-list">{entries}</ol>"#)
    };
    pages.push(Page {
        path: "/blog/".into(),
        title: "Sekka blog".into(),
        description: "Posts about Sekka and its development.".into(),
        body,
    });
    Ok(pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_matter_ends_on_its_own_line() {
        assert_eq!(
            split_front_matter("+++\r\na = '+++'\r\n+++\r\n# Hi\r\n").unwrap(),
            ("a = '+++'\r\n", "# Hi\r\n")
        );
        assert!(split_front_matter("no metadata").is_err());
        assert!(split_front_matter("+++\na = '+++'").is_err());
    }

    #[test]
    fn blog_filters_sorts_and_renders_posts() -> Result<()> {
        let directory = std::env::temp_dir().join(format!("sekka-blog-{}", std::process::id()));
        let empty = pages(&directory, false)?;
        assert_eq!(empty.len(), 1);
        assert!(empty[0].body.contains("No posts have been published yet."));
        fs::create_dir_all(&directory)?;
        let post = |slug, date, extra| {
            fs::write(
                directory.join(format!("{slug}.md")),
                format!(
                    "+++\ntitle = 'Snow & ice'\ndescription = 'A <test>'\ndate = {date}\n{extra}\n+++\n## News\n\n**Hello**."
                ),
            )
        };
        post(
            "later",
            "2024-02-29",
            "author = 'R & D'\ntags = ['Nix', 'design']",
        )?;
        post("first", "2024-02-29", "")?;
        post("older", "2023-11-30", "")?;
        post("draft", "2025-01-01", "draft = true")?;

        let public = pages(&directory, false)?;
        assert_eq!(
            public.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(),
            ["/blog/first/", "/blog/later/", "/blog/older/", "/blog/"]
        );
        let index = &public.last().unwrap().body;
        assert!(!index.contains("/blog/draft/"));
        assert!(index.contains(r#"<a href="/blog/later/">Snow &amp; ice</a>"#));
        let article = &public[1].body;
        for content in [
            "<h2>News</h2>",
            "<strong>Hello</strong>",
            "A &lt;test&gt;",
            "By R &amp; D",
            "Nix, design",
            r#"<time datetime="2024-02-29">"#,
        ] {
            assert!(article.contains(content), "{content}");
        }
        let preview = pages(&directory, true)?;
        assert_eq!(preview[0].path, "/blog/draft/");
        assert!(preview[0].body.contains("<strong>Draft</strong>"));

        post("bad", "2025-02-29", "")?;
        let error = pages(&directory, false).err().expect("date is invalid");
        assert!(format!("{error:#}").contains("bad.md"));
        assert!(format!("{error:#}").contains("2025-02-29"));
        fs::remove_dir_all(directory)?;
        Ok(())
    }
}
