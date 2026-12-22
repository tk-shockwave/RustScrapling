//! Login-free readers for the sites behind `rustscrapling source`, the media
//! downloader and the built-in search engines. Each module turns the public
//! endpoints of one family of sites into the CLI's document format.

pub mod canonical_url;
pub mod common;
pub mod media;
pub mod media_download;
pub mod official;
pub mod reddit;
pub mod search;
pub mod social;
pub mod x;
