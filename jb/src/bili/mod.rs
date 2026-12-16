use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::process::exit;

use indicatif::BinaryBytes;
use jb_core::bili::types::{
    self, BiliError, BiliId, Episode, PlayurlInfo, SectionEpisode, SupportFormat,
};
use jb_core::bili::{
    fetch_bangumi_info, fetch_bangumi_playurl, fetch_bili_info, fetch_playurl, is_pcdn, parse_desc,
};
use regex::{Regex, regex};
use tokio::fs;
use tracing::{error, info, warn};
use url::Url;

use crate::curl::{get_client, stream_download};
use crate::ffmpeg::FFmpeg;
use crate::{BLUE, CYAN, GREEN, NC, Options, RED, align_left, padding_left, terminal_width};

pub async fn crawler_bili(input: &str, options: &Options) -> Result<bool, i32> {
    let mut text = input.to_string();
    let re = Regex::new(
        r"(?:(?:https?://)?bilibili\.com/video/)?(av\d{2,16}|(?:BV|bv)[0-9a-zA-Z]{8,12})",
    )
    .unwrap();
    let b23_re = Regex::new(r"(?:https?://)?b23\.tv\\?/([0-9a-zA-Z]{7,7})").unwrap();
    let bangumi_re =
        Regex::new(r"(?:(?:https?://)?bilibili\.com/bangumi/play/)?ep(\d{1,10})").unwrap();
    let bangumi_b23_re =
        Regex::new(r"(?:https?://)?(?:b23\.tv|bili2233\.cn)\\?/(ep\d{1,10})").unwrap();

    if let Some(caps) = bangumi_b23_re.captures(&text) {
        let (_, [ep]) = caps.extract();
        text = ep.to_string();
    } else if let Some(caps) = b23_re.captures(&text) {
        let (_, [b23_id]) = caps.extract();
        info!("b23.tv: {b23_id}");

        if b23_id.starts_with("ep") {
            text = b23_id.to_string();
        } else {
            let url = format!("https://b23.tv/{}", b23_id);
            let client = get_client().build().unwrap();
            let response = match client.get(url).send().await {
                Ok(r) => r,
                Err(e) => {
                    error!("failed to request b23.tv: {e}");
                    eprintln!("{RED}error{NC}: failed to parse bilibili short link.");
                    return Err(400);
                }
            };
            if let Some(location) = response
                .headers()
                .get("location")
                .and_then(|l| l.to_str().ok())
            {
                text = location.to_string();
            } else {
                eprintln!("{RED}error{NC}: failed to parse bilibili short link.");
                return Err(400);
            }
        }
    }

    if let Some(caps) = re.captures(&text) {
        let (_, [id]) = caps.extract();
        info!("bilibili video id: {id}");
        let bili_id = if let Some(aid) = id.strip_prefix("av") {
            BiliId::from_aid(aid.parse().unwrap())
        } else {
            BiliId::from_bvid(id)
        };
        let Some(bili_id) = bili_id else {
            eprintln!("{RED}error{NC}: Invalid avid/bvid: {id}");
            exit(400);
        };

        if let Err(e) = BiliCrawler::new(bili_id, options).crawl_video().await {
            eprintln!("{RED}error{NC}: failed to get bilibili video (input: `{id}`): {e}");
            exit(500);
        }

        return Ok(true);
    }

    if let Some(caps) = bangumi_re.captures(&text) {
        let (_, [id]) = caps.extract();
        info!("bilibili bangumi ep_id: {id}");
        let ep_id = id.parse().unwrap();
        if let Err(e) = BiliCrawler::new(BiliId::from_raw(0, ""), options)
            .crawl_bangumi(ep_id)
            .await
        {
            eprintln!("{RED}error{NC}: failed to get bilibili bangumi (ep_id: {ep_id}): {e}");
            exit(500);
        }

        return Ok(true);
    }

    Ok(false)
}

struct BiliCrawler {
    bili_id: BiliId,
    options: Options,
    client: wreq::Client,
    cache_dir: PathBuf,
    headers: Vec<(&'static str, String)>,
}

impl BiliCrawler {
    pub fn new(bili_id: BiliId, options: &Options) -> Self {
        let client = get_client()
            .build()
            .expect("failed to create the http client");
        let cache_dir = crate::home_dir().unwrap_or(PathBuf::from(".")).join("bili");
        let referer = format!("https://www.bilibili.com/video/{}/", bili_id.bvid());
        let headers = vec![("referer", referer)];

        Self {
            bili_id,
            options: options.clone(),
            client,
            cache_dir,
            headers,
        }
    }

    pub async fn crawl_video(self) -> Result<(), BiliError> {
        let types::BiliInfo {
            title,
            desc_v2,
            pic,
            pages,
            ..
        } = fetch_bili_info(
            &self.client,
            self.bili_id.clone(),
            &self.options.cookies,
            &self.cache_dir,
        )
        .await?;
        println!();
        println!(" {CYAN}{}{NC}  哔哩哔哩 Bilibili", align_left("Site:", 13));
        println!(
            " {CYAN}{}{NC}  {}",
            align_left("BVid:", 13),
            self.bili_id.bvid()
        );
        println!(" {CYAN}{}{NC}  {}", align_left("Title:", 13), title);
        let desc = match desc_v2 {
            Some(d) => parse_desc(&d),
            None => String::new(),
        };
        let desc = desc.trim();
        if desc.contains('\n') {
            println!(" {CYAN}Description:{NC}\n {}", padding_left(desc, 1));
        } else {
            println!(" {CYAN}{}{NC}  {}", align_left("Description:", 13), desc);
        }

        let p = 1;
        let mut page = None;
        // if info.pages.len() > 2 {}
        for pa in pages {
            if pa.page == p {
                page = Some(pa);
                break;
            }
        }
        let types::Page { cid, part, .. } = page.unwrap_or_else(|| {
            eprintln!("{RED}error{NC}: no video with page=`{p}` found.");
            exit(1)
        });

        let playurl = fetch_playurl(
            &self.client,
            self.bili_id.clone(),
            cid,
            None,
            &self.options.cookies,
            &self.cache_dir,
        )
        .await?;

        let mut target = title.to_string();
        if p > 1 {
            target.push_str(" P");
            target.push_str(&p.to_string());
            target.push(' ');
            target.push_str(&part);
        }
        target = match crate::utils::sanitize_file_stem(&target) {
            Some(target) => target,
            None => format!("{}_{}", self.bili_id.bvid(), cid),
        };

        self.do_playurl(playurl, &target).await?;

        if !self.options.info_only && !self.options.video_only && !self.options.audio_only {
            let pic_path = format!("{target}_pic.jpg");
            println!(" {GREEN}Downloading{NC} {pic_path}");
            match stream_download(&self.client, &pic, &pic_path, &self.headers).await {
                Ok(_) => {}
                Err(e) => {
                    eprintln!("{RED}error{NC}: {e}");
                    exit(1);
                }
            }
        }

        Ok(())
    }

    pub async fn crawl_bangumi(mut self, ep_id: u64) -> Result<(), BiliError> {
        fs::create_dir_all(&self.cache_dir).await?;

        let types::BangumiInfo {
            media_id,
            season_title,
            episodes,
            section,
            ..
        } = fetch_bangumi_info(&self.client, ep_id, &self.options.cookies, &self.cache_dir).await?;

        println!();
        println!(" {CYAN}{}{NC}  哔哩哔哩 Bilibili", align_left("Site:", 15));
        println!(" {CYAN}{}{NC}  {}", align_left("media_id:", 15), media_id);
        println!(
            " {CYAN}{}{NC}  {}",
            align_left("Season Title:", 15),
            season_title
        );

        let (ep, previous, next) =
            if let Some((episode, previous, next)) = find_episode(&episodes, ep_id) {
                (Ep::from(episode), previous, next)
            } else if let Some(ref sections) = section {
                let mut t = None;
                for sec in sections.iter() {
                    if let Some(ep) = find_section_episode(&sec.episodes, ep_id) {
                        t = Some(ep);
                    }
                }

                if let Some((ep, prev, next)) = t
                    && let Ok(ok) = ep.try_into()
                {
                    (ok, prev, next)
                } else {
                    eprintln!("{RED}error{NC}: episode {ep_id} not found");
                    return Ok(());
                }
            } else {
                eprintln!("{RED}error{NC}: episode {ep_id} not found");
                return Ok(());
            };

        println!(" {CYAN}{}{NC}  ep{}", align_left("Episode ID:", 15), ep_id);
        println!(
            " {CYAN}{}{NC}  {}",
            align_left("Episode Title:", 15),
            ep.show_title
        );
        if let Some(prev) = previous {
            println!(
                " {CYAN}{}{NC}  {}",
                align_left("Previous episode:", 15),
                prev
            );
        }
        if let Some(ne) = next {
            println!(" {CYAN}{}{NC}  {}", align_left("Next episode:", 15), ne);
        }

        let cid = ep.cid;
        let playurl = fetch_bangumi_playurl(
            &self.client,
            ep_id,
            ep.aid,
            ep.bvid,
            cid,
            &self.options.cookies,
            &self.cache_dir,
        )
        .await?;

        let referer = format!("https://www.bilibili.com/bangumi/play/{}", ep_id);
        self.headers = vec![("referer", referer)];
        let mut target = format!("{season_title} {}", ep.show_title);
        target = match crate::utils::sanitize_file_stem(&target) {
            Some(target) => target,
            None => format!("ep{ep_id}_{cid}"),
        };

        self.do_playurl(playurl, &target).await?;

        Ok(())
    }

    async fn do_playurl(&self, playurl: PlayurlInfo, target: &str) -> Result<(), BiliError> {
        let support_formats = playurl.support_formats.as_ref().unwrap();

        let (videos, audios) = parse_streams(&playurl);

        let width = terminal_width().unwrap_or(59) as usize;

        let pad = if width >= 80 { "     " } else { "   " };

        let audio = audios.into_iter().max_by_key(|x| x.id);

        if self.options.info_only {
            println!(" {CYAN}Videos:{NC}");

            for format in support_formats {
                let video = videos.iter().find(|v| v.id == format.quality);
                print_stream(pad, (&*format).into(), video, audio.as_ref());
            }

            return Ok(());
        }
        let video = if let Some(ref expected_quality) = self.options.quality {
            find_expected_quality_video(&videos, expected_quality)
                .into_iter()
                .min_by_key(|v| v.codecid)
        } else {
            videos.first()
        }
        .unwrap_or_else(|| {
            eprintln!(
                "{RED}error{NC}: no video with quality=`{}` found.",
                self.options.quality.as_ref().unwrap()
            );
            exit(400);
        });
        println!(" {CYAN}Selected video:{NC}");

        let format = support_formats.iter().find(|x| x.quality == video.id);
        let format = match format {
            Some(fmt) => fmt.into(),
            None => Format {
                quality: video.id,
                new_description: match video.id {
                    16 => "360P 流畅",
                    32 => "480P 标清",
                    64 => "720P 准高清",
                    80 => "1080P 高清",
                    112 => "1080P 高码率",
                    120 => "4K 超高清",
                    125 => "HDR 真彩色",
                    _ => "未知画质",
                },
            },
        };
        print_stream(pad, format, Some(video), audio.as_ref());

        let name = format!("{target}.mp4");
        let video_name = format!(
            "{target}_video_{}{}.mp4",
            video.id,
            if let Some(c) = video.codecid {
                format!("-{c}")
            } else {
                String::new()
            }
        );

        let check = if self.options.audio_only {
            if let Some(au) = &audio {
                Cow::Owned(PathBuf::from(format!("{target}_audio_{}.mp4", au.id)))
            } else {
                error!("option --audio-only be setted, but there is no audio stream found.");
                exit(1);
            }
        } else if self.options.video_only {
            Cow::Borrowed(Path::new(&video_name))
        } else {
            Cow::Borrowed(Path::new(&name))
        };

        if fs::try_exists(check).await? {
            println!(" {GREEN}Downloaded.{NC}");
            return Ok(());
        }

        let download_video = !self.options.audio_only;
        let download_audio = !self.options.video_only;
        let download_both = download_video && download_audio;

        if download_video {
            self.download_stream(&video.urls, &video_name).await;
        }
        if self.options.video_only {
            println!(" {GREEN}Download successful{NC}");
            return Ok(());
        }

        println!();
        if let Some(au) = audio {
            let audio_name = format!("{target}_audio_{}.mp4", au.id);

            if download_audio {
                self.download_stream(&au.urls, &audio_name).await;
            }

            if download_both {
                println!(" {GREEN}Merging{NC} {name}");
                if let Err(e) = self.merge_streams(&video_name, &audio_name, &name).await {
                    eprintln!("{RED}error{NC}: {e}");
                    exit(1);
                }

                if !self.options.keep_temps {
                    fs::remove_file(video_name).await?;
                    fs::remove_file(audio_name).await?;
                }
            }
        } else if download_both {
            if self.options.keep_temps {
                fs::copy(video_name, name).await?;
            } else {
                fs::rename(video_name, name).await?;
            }
        }

        println!(" {GREEN}Download successful{NC}");
        Ok(())
    }

    async fn download_stream<'a>(&self, urls: &[Cow<'a, str>], file_name: &str) {
        let mut urls = urls.iter();
        let mut i = 0;
        loop {
            let url = match urls.next() {
                Some(url) => {
                    let u = Url::parse(url).unwrap();
                    let host = u.host_str().unwrap();
                    if !self.options.allow_pcdn && is_pcdn(host) {
                        continue;
                    }

                    info!("CDN: {}", host);
                    println!(
                        " {GREEN}Downloading{NC} {file_name}{}",
                        if i == 0 {
                            String::new()
                        } else {
                            format!(" Retry {i}")
                        }
                    );
                    url
                }
                None => {
                    eprintln!("{RED}error{NC}: download failed");
                    exit(1);
                }
            };
            match stream_download(&self.client, url, &file_name, &self.headers).await {
                Ok(_) => {
                    break;
                }
                Err(e) => {
                    warn!("download try {i} failed: {e}");
                }
            }
            i += 1;
        }
    }

    async fn merge_streams(
        &self,
        video_name: &str,
        audio_name: &str,
        name: &str,
    ) -> Result<(), String> {
        match FFmpeg::new()
            .arg("-i")
            .arg(&audio_name)
            .arg("-i")
            .arg(&video_name)
            .args(["-c:a", "copy", "-c:v", "copy", "-y"])
            .arg(&name)
            .run()
            .await
        {
            Ok(status) => {
                if !status.success() {
                    Err(format!("ffmpeg exited with status: {:?}", status.code()))
                } else {
                    Ok(())
                }
            }
            Err(e) => Err(format!("merging video and audio failed: {e}")),
        }
    }
}

fn find_episode(
    episodes: &[Episode],
    ep_id: u64,
) -> Option<(&Episode, Option<String>, Option<String>)> {
    if let Some(index) = episodes.iter().position(|ep| ep.ep_id == ep_id) {
        let previous = index.checked_sub(1).and_then(|i| episodes.get(i));
        let episode = &episodes[index];
        let next = episodes.get(index + 1);

        let previous = previous.map(|prev| format!("[ep{}] {}", prev.ep_id, prev.show_title));
        let next = next.map(|ne| format!("[ep{}] {}", ne.ep_id, ne.show_title));
        Some((episode, previous, next))
    } else {
        None
    }
}

fn find_section_episode(
    episodes: &[SectionEpisode],
    ep_id: u64,
) -> Option<(&SectionEpisode, Option<String>, Option<String>)> {
    if let Some(index) = episodes.iter().position(|ep| ep.ep_id == ep_id) {
        let previous = index.checked_sub(1).and_then(|i| episodes.get(i));
        let episode = &episodes[index];
        let next = episodes.get(index + 1);

        let previous = previous.map(|ep| {
            if let Some(ref title) = ep.show_title {
                format!("[ep{}] {}", ep.ep_id, title)
            } else {
                format!("[ep{}]", ep.ep_id)
            }
        });
        let next = next.map(|ep| {
            if let Some(ref title) = ep.show_title {
                format!("[ep{}] {}", ep.ep_id, title)
            } else {
                format!("[ep{}]", ep.ep_id)
            }
        });
        Some((episode, previous, next))
    } else {
        None
    }
}

struct Ep<'a> {
    aid: u64,
    bvid: &'a str,
    cid: i64,
    show_title: &'a str,
}

impl<'a> From<&'a Episode> for Ep<'a> {
    fn from(x: &'a Episode) -> Self {
        Self {
            aid: x.aid,
            bvid: &x.bvid,
            cid: x.cid,
            show_title: &x.show_title,
        }
    }
}

impl<'a> TryFrom<&'a SectionEpisode> for Ep<'a> {
    type Error = ();

    fn try_from(x: &'a SectionEpisode) -> Result<Self, Self::Error> {
        if let Some(ref bvid) = x.bvid
            && let Some(ref show_title) = x.show_title
        {
            Ok(Self {
                aid: x.aid,
                bvid,
                cid: x.cid,
                show_title,
            })
        } else {
            Err(())
        }
    }
}

struct Video<'a> {
    id: i32,
    size: u64,
    urls: Vec<Cow<'a, str>>,
    codecs: Option<&'a str>,
    codecid: Option<i32>,
}

struct Audio<'a> {
    id: i32,
    size: u64,
    urls: Vec<Cow<'a, str>>,
}

struct Format<'a> {
    quality: i32,
    new_description: &'a str,
}

impl<'a> From<&'a SupportFormat> for Format<'a> {
    fn from(x: &'a SupportFormat) -> Self {
        Self {
            quality: x.quality,
            new_description: &x.new_description,
        }
    }
}

fn parse_streams<'a>(playurl: &'a PlayurlInfo) -> (Vec<Video<'a>>, Vec<Audio<'a>>) {
    const HW_CDN: &str = "https://upos-sz-mirrorcos.bilivideo.com";

    let quality = playurl.quality.unwrap();
    let mut videos = Vec::new();
    let mut audios = Vec::new();
    let re = regex!(r"https://[^/]*akamaized\.net");

    if let Some(ref da) = playurl.dash {
        let duration = da.duration;

        for v in da.video.iter() {
            if v.mime_type == "video/mp4" {
                let mut urls = Vec::with_capacity(1 + v.backup_url.len());
                urls.push(re.replace(&v.base_url, HW_CDN));
                urls.extend(v.backup_url.iter().map(|u| re.replace(u, HW_CDN)));
                videos.push(Video {
                    id: v.id,
                    size: v.bandwidth as u64 * duration as u64 / 8,
                    urls,
                    codecs: Some(&v.codecs),
                    codecid: Some(v.codecid),
                });
            }
        }

        if let Some(ref au) = da.audio {
            for v in au.iter() {
                if v.mime_type == "audio/mp4" {
                    let mut urls = Vec::with_capacity(1 + v.backup_url.len());

                    urls.push(re.replace(&v.base_url, HW_CDN));
                    urls.extend(v.backup_url.iter().map(|u| re.replace(u, HW_CDN)));
                    audios.push(Audio {
                        id: v.id,
                        size: v.bandwidth as u64 * duration as u64 / 8,
                        urls,
                    });
                }
            }
        }
    }

    if let Some(ref durl) = playurl.durl {
        let types::DurlInfo {
            url,
            backup_url,
            size,
        } = durl.iter().next().unwrap();
        let mut urls = Vec::with_capacity(1 + backup_url.as_ref().map(|b| b.len()).unwrap_or(0));

        urls.push(re.replace(url, HW_CDN));

        if let Some(backup) = backup_url {
            urls.extend(backup.iter().map(|u| re.replace(u, HW_CDN)));
        }

        videos.push(Video {
            id: quality,
            size: *size as u64,
            urls,
            codecs: None,
            codecid: None,
        });
    }

    if videos.is_empty() {
        eprintln!("{RED}error{NC}: no stream information was parsed.");
        exit(500);
    };
    videos.sort_by(|a, b| {
        // id 降序, codecid 升序
        b.id.cmp(&a.id).then_with(|| a.codecid.cmp(&b.codecid))
    });

    (videos, audios)
}

fn print_stream<'a>(pad: &str, format: Format<'a>, video: Option<&Video>, audio: Option<&Audio>) {
    let mut quality = format.quality.to_string();
    let mut description = format.new_description.to_string();
    let mut size = 0;

    if let Some(v) = video {
        if let Some(codecid) = v.codecid {
            quality.push('-');
            quality.push_str(&codecid.to_string());
        }

        if let Some(c) = v.codecs {
            description.push(' ');
            description.push_str(c);
        }

        size = v.size;
        if let Some(a) = audio {
            size += a.size;
        }
    }

    println!("{pad}{BLUE}[{}]{NC}", quality);
    println!(
        "{pad}{CYAN}{}{NC}  {}",
        align_left("Quality:", 10),
        description
    );
    if size > 0 {
        println!(
            "{pad}{CYAN}{}{NC}  {}",
            align_left("Size:", 10),
            BinaryBytes(size)
        );
    }
    if video.is_some() {
        println!(
            "{pad}{CYAN}{}{NC}  jb -q {} ...",
            align_left("# Download with", 10),
            quality
        );
    } else {
        println!("{pad}{CYAN}# Need login{NC}");
    }
    println!();
}

fn parse_expected_quality(s: &str) -> Result<(i32, Option<i32>), &'static str> {
    let (id_part, code_part) = match s.split_once('-') {
        Some((id, code)) => (id, Some(code)),
        None => (s, None),
    };

    let id: i32 = id_part.parse().map_err(|_| "invalid id")?;
    if id < 0 {
        return Err("id must be non-negative");
    }

    let codecid = match code_part {
        Some(code) => {
            let c: i32 = code.parse().map_err(|_| "invalid codecid")?;
            if c < 0 {
                return Err("codecid must be non-negative");
            }
            Some(c)
        }
        None => None,
    };

    Ok((id, codecid))
}

fn find_expected_quality_video<'a>(
    videos: &'a [Video],
    expected_quality: &str,
) -> Vec<&'a Video<'a>> {
    let (id, codecid) = match parse_expected_quality(expected_quality) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{RED}error{NC}: {e}");
            exit(400);
        }
    };

    videos
        .iter()
        .filter(|v| v.id == id && codecid.is_none_or(|c| v.codecid == Some(c)))
        .collect()
}
