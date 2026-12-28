//! libcurl 7.88.1, Debian Bookworm Linux amd64, easy interface only.
//! Fresh HTTP/1.1 handle per action. No redirects, proxies or retries.
use std::ffi::{c_char, c_int, c_long, c_void, CString};
use std::ptr::null_mut;
use std::sync::OnceLock;

#[link(name="curl")]
unsafe extern "C" {
    fn curl_global_init(flags:c_long)->c_int;
    fn curl_easy_init()->*mut c_void;
    fn curl_easy_cleanup(h:*mut c_void);
    fn curl_easy_setopt(h:*mut c_void, key:c_int, ...)->c_int;
    fn curl_easy_perform(h:*mut c_void)->c_int;
    fn curl_easy_getinfo(h:*mut c_void, key:c_int, ...)->c_int;
    fn curl_slist_append(l:*mut c_void,s:*const c_char)->*mut c_void;
    fn curl_slist_free_all(l:*mut c_void);
}

const IDP:&str="https://idp.comprobanteselectronicos.go.cr/auth/realms/rut-stag/protocol/openid-connect/token";
pub const API:&str="https://api-sandbox.comprobanteselectronicos.go.cr/recepcion/v1/recepcion";
pub enum Action<'a> {
    Authenticate(&'a str), Query{key:&'a str,bearer:&'a str},
    Submit{body:&'a [u8],bearer:&'a str}
}
impl Action<'_>{
    pub fn label(&self)->&'static str{
        match self { 
            Self::Authenticate(_)=>"POST_OAUTH_STAG", Self::Query{..}=>"GET_STATUS_STAG",
            Self::Submit{..}=>"POST_FE_STAG" }
    }
    fn url(&self)->String{
        match self{Self::Authenticate(_)=>IDP.to_owned(),
            Self::Submit{..}=>API.to_owned(),Self::Query{key,..}=>format!("{API}/{key}")}
    }
}

pub struct Reply{
    pub curl:i32,pub http:i64,pub verify:i64,pub connected_us:i64,pub handshake_us:i64,
    pub wrote_http:bool,pub body:Vec<u8>,pub headers:std::collections::BTreeMap<String,String>,
}
impl Reply{
    pub fn tls_ok(&self)->bool{self.handshake_us>0 && self.verify==0}
    pub fn ok(&self)->bool{self.curl==0 && self.tls_ok() && self.http==200}
}
struct Handle{h:*mut c_void,headers:*mut c_void}
impl Drop for Handle{
    fn drop(&mut self){unsafe{curl_easy_cleanup(self.h);curl_slist_free_all(self.headers)}}
}
extern "C" fn receive(ptr:*mut u8,size:usize,n:usize,out:*mut c_void)->usize{
    let bytes=size.saturating_mul(n);
    if bytes==0||bytes>2*1024*1024{return 0}
    // libcurl invokes this synchronously with a valid slice and WRITEDATA pointer.
    let dest=unsafe{&mut *out.cast::<Vec<u8>>()};
    if dest.len()+bytes>2*1024*1024{return 0}
    dest.extend_from_slice(unsafe{std::slice::from_raw_parts(ptr,bytes)});
    bytes
}

pub fn send(action:&Action<'_>)->Result<Reply,&'static str>{
    static INIT:OnceLock<i32>=OnceLock::new();
    if *INIT.get_or_init(||unsafe{curl_global_init(3)})!=0{return Err("curl_init")}
    let url=CString::new(action.url()).map_err(|_|"url")?;
    let mut body=Vec::<u8>::new();
    let mut raw=Vec::<u8>::new();
    // C variadics use long for CURLOPT_LONG and char* for string options.
    // All borrowed buffers live through perform and handle cleanup.
    unsafe{
        let h=curl_easy_init();
        if h.is_null(){return Err("curl_handle")}
        let mut owner=Handle{h,headers:null_mut()};
        macro_rules! set {($key:expr,$val:expr)=>{if curl_easy_setopt(h,$key,$val)!=0{return Err("curl_option")}}}
        set!(10002,url.as_ptr());  // URL
        set!(10004,c"".as_ptr()); // disable proxy, including env
        set!(10318,c"https".as_ptr());
        set!(278,1_i64); // DISALLOW_USERNAME_IN_URL
        set!(84,2_i64); // HTTP_VERSION_1_1
        set!(52,0_i64); // FOLLOWLOCATION
        set!(74,1_i64); // FRESH_CONNECT
        set!(64,1_i64); // VERIFYPEER
        set!(81,2_i64); // VERIFYHOST
        set!(32,6_i64); // SSLVERSION TLSv1.2 minimum
        set!(99,1_i64); // NOSIGNAL
        set!(156,12_000_i64); // CONNECTTIMEOUT_MS
        set!(155,25_000_i64); // TIMEOUT_MS
        set!(10001,(&mut body as *mut Vec<u8>).cast::<c_void>());
        set!(20011,receive as extern "C" fn(*mut u8,usize,usize,*mut c_void)->usize);
        set!(10029,(&mut raw as *mut Vec<u8>).cast::<c_void>()); // HEADERDATA
        set!(20079,receive as extern "C" fn(*mut u8,usize,usize,*mut c_void)->usize); // HEADERFUNCTION
        match action{
            Action::Authenticate(form)=>{
                set!(47,1_i64); // POST, default form content type
                set!(60,form.len() as c_long);
                set!(10015,form.as_ptr().cast::<c_char>());
            }
            Action::Query{bearer,..}|Action::Submit{bearer,..}=>{
                let auth=CString::new(format!("Authorization: Bearer {bearer}")).map_err(|_|"invalid_token")?;
                owner.headers=curl_slist_append(null_mut(),auth.as_ptr());
                if owner.headers.is_null(){return Err("curl_header")}
                if let Action::Submit{body,..}=action {
                    for header in [c"Content-Type: application/json",c"Expect:"]{
                        let updated=curl_slist_append(owner.headers,header.as_ptr());
                        if updated.is_null(){return Err("curl_header")}
                        owner.headers=updated;
                    }
                    set!(47,1_i64);
                    set!(60,body.len() as c_long);
                    set!(10015,body.as_ptr().cast::<c_char>());
                }
                set!(10023,owner.headers);
            }
        }
        let curl=curl_easy_perform(h);
        let read=|key|->Result<i64,&'static str>{
            let mut value=0_i64;
            if curl_easy_getinfo(h,key,&mut value as *mut i64)!=0 {return Err("curl_info")}
            Ok(value)
        };
        let mut headers=std::collections::BTreeMap::new();
        for line in String::from_utf8_lossy(&raw).lines(){
            if line.starts_with("HTTP/"){headers.clear();}
            if let Some((k,v))=line.split_once(':'){
                let key=k.to_ascii_lowercase();
                if matches!(key.as_str(),"location"|"x-error-cause"|"retry-after"|"date"|"content-type"){
                    // Keep significant whitespace in the observed 400 cause.
                    let value=if key=="x-error-cause"{v.strip_prefix(' ').unwrap_or(v)}else{v.trim()};
                    headers.entry(key).and_modify(|v:&mut String|*v=String::from("duplicate")).or_insert(value.to_owned());
                }
            }
        }
        Ok(Reply{headers,curl,http:read(0x200002)?,verify:read(0x20000d)?,
            connected_us:read(0x600034)?,handshake_us:read(0x600038)?,
            wrote_http:read(0x20000c)?>0,body})
    }
}
