//! Conservative ISO-BMFF/QuickTime writer: preserves movie/track headers, edit
//! lists, original compressed audio samples, timed metadata/timecode/text
//! tracks (copied sample for sample) and safe container metadata. A track
//! whose sample layout cannot be rewritten safely is left out with a note;
//! a movie whose main video track cannot be read is rejected.
use crate::{Result,Settings,Info,Output,MetadataSummary,dimensions};
use crate::video_tone::{self,Plan,Transfer,Converter};
use rusty_h264_encoder::{Encoder,EncoderConfig,Preset};
use rusty_h264_common::YuvFrame;
use image::{GrayImage,imageops};
type B<'a>=(&'a [u8], &'a [u8]); // type, payload
fn u32at(b:&[u8],p:usize)->Result<u32>{Ok(u32::from_be_bytes(b.get(p..p+4).ok_or("Truncated MP4 field")?.try_into().unwrap()))}
fn u64at(b:&[u8],p:usize)->Result<u64>{Ok(u64::from_be_bytes(b.get(p..p+8).ok_or("Truncated MP4 field")?.try_into().unwrap()))}
fn u16at(b:&[u8],p:usize)->Result<u16>{Ok(u16::from_be_bytes(b.get(p..p+2).ok_or("Truncated MP4 field")?.try_into().unwrap()))}
/// Child boxes of a container. QuickTime may end a child-atom list with a
/// 32-bit zero terminator, and Apple writers emit one (QuickTime File Format,
/// "atom containers"); other writers pad with zeros. An all-zero tail is that
/// padding, not a box. Any other leftover shorter than a box header is
/// damage and still fails, so a damaged colour or codec box is never
/// silently skipped.
fn boxes(mut b:&[u8])->Result<Vec<B<'_>>> {
    let mut o=Vec::new();
    while !b.is_empty(){
        if b.iter().all(|&x|x==0){break;}
        if b.len()<8{return Err(format!("Truncated MP4 box ({} unreadable bytes at the end of a container)",b.len()));}
        let mut n=u32at(b,0)? as u64;let mut h=8;
        if n==1{n=u64at(b,8)?;h=16;}else if n==0{n=b.len() as u64;}
        if n<h as u64||n>b.len() as u64{return Err("Invalid MP4 box size".into());}
        let n=n as usize;o.push((&b[4..8],&b[h..n]));b=&b[n..];
        if o.len()>100_000{return Err("Too many MP4 boxes".into());}
    }Ok(o)
}
/// Top-level boxes, tolerating damage after the movie: trailing padding or a
/// truncated final box is ignored once `moov` has been read (any sample that
/// points into missing data still fails when the tracks are read).
fn top_boxes(b:&[u8])->Result<(Vec<B<'_>>,Option<String>)>{
    let mut o=Vec::new();let mut rest=b;
    while !rest.is_empty(){
        let one=rest.get(..8).and_then(|h|{let n=u32::from_be_bytes(h[..4].try_into().unwrap()) as u64;let (n,hl)=match n{1=>(rest.get(8..16).map(|x|u64::from_be_bytes(x.try_into().unwrap()))?,16),0=>(rest.len() as u64,8),n=>(n,8)};(n>=hl as u64&&n<=rest.len() as u64).then_some((n as usize,hl))});
        match one {
            Some((n,hl))=>{o.push((&rest[4..8],&rest[hl..n]));rest=&rest[n..];}
            None if o.iter().any(|x:&B|x.0==b"moov")=>return Ok((o,Some(format!("{} bytes of unreadable data at the end of the file were ignored.",rest.len())))),
            None=>return boxes(b).map(|v|(v,None)),
        }
        if o.len()>100_000{return Err("Too many MP4 boxes".into());}
    }
    Ok((o,None))
}
/// Handler type of a `trak` box, read without validating the rest of it.
fn handler(trak:&[u8])->Option<[u8;4]>{
    let md=boxes(get(&boxes(trak).ok()?,b"mdia").ok()?).ok()?;
    get(&md,b"hdlr").ok()?.get(8..12)?.try_into().ok()
}
/// Track-header flag "enabled" (ISO/IEC 14496-12 8.3.2).
fn enabled(trak:&[u8])->bool{
    boxes(trak).ok().and_then(|v|get(&v,b"tkhd").ok().and_then(|t|t.get(3).copied())).is_none_or(|f|f&1!=0)
}
/// `tkhd` track ID and duration (movie timescale), versions 0 and 1.
fn tkhd(trak:&[u8])->Option<&[u8]>{get(&boxes(trak).ok()?,b"tkhd").ok()}
fn track_id(trak:&[u8])->Option<u32>{let t=tkhd(trak)?;u32at(t,if t.first()==Some(&1){20}else{12}).ok()}
fn track_duration(trak:&[u8])->Option<u64>{let t=tkhd(trak)?;if t.first()==Some(&1){u64at(t,28).ok()}else{u32at(t,20).ok().map(u64::from)}}
/// Track IDs a `trak` references through its `tref` box (any reference type).
fn tref_ids(trak:&[u8])->Vec<u32>{
    boxes(trak).ok().and_then(|v|get(&v,b"tref").ok().and_then(|r|boxes(r).ok()))
        .map(|refs|refs.iter().flat_map(|(_,ids)|ids.chunks_exact(4).map(|c|u32::from_be_bytes(c.try_into().unwrap()))).collect()).unwrap_or_default()
}
/// Tracks that only make sense with a left-out track also go: one that
/// references only left-out tracks (timed metadata `cdsc` for a Cinematic
/// disparity track), or one referenced by left-out tracks and by no kept
/// track (the timecode track of a second angle). `refs` holds each track's
/// ID and the IDs its `tref` names. The main track is never removed.
/// Returns the indices newly removed.
fn settle_dependencies(keep:&mut [bool],main:usize,refs:&[(Option<u32>,Vec<u32>)])->Vec<usize>{
    let mut removed=vec![];
    loop {
        let gone:Vec<u32>=refs.iter().zip(keep.iter()).filter(|x|!*x.1).filter_map(|x|x.0.0).collect();
        let referenced_by=|id:u32,kept:bool|refs.iter().zip(keep.iter()).any(|((_,r),&k)|k==kept&&r.contains(&id));
        let orphan=(0..refs.len()).find(|&i|keep[i]&&i!=main&&{
            let (id,r)=&refs[i];
            (!r.is_empty()&&r.iter().all(|x|gone.contains(x)))
                ||id.is_some_and(|id|referenced_by(id,false)&&!referenced_by(id,true))
        });
        let Some(i)=orphan else {return removed};
        keep[i]=false;removed.push(i);
    }
}
/// `tref` payload without references to `gone`; `None` when nothing is left.
fn filter_tref(v:&[u8],gone:&[u32])->Result<Option<Vec<u8>>>{
    let mut out=vec![];
    for (tag,ids) in boxes(v)?{
        let kept:Vec<u8>=ids.chunks_exact(4).filter(|c|!gone.contains(&u32::from_be_bytes((*c).try_into().unwrap()))).flatten().copied().collect();
        if !kept.is_empty(){out.extend(boxout(tag,&kept));}
    }
    Ok((!out.is_empty()).then_some(out))
}
/// `mvhd` payload with a new duration.
fn with_duration(mvhd:&[u8],d:u64)->Result<Vec<u8>>{
    let mut m=mvhd.to_vec();
    match m.first() {
        Some(1) if m.len()>=32=>m[24..32].copy_from_slice(&d.to_be_bytes()),
        Some(0) if m.len()>=20=>m[16..20].copy_from_slice(&u32::try_from(d).map_err(|_|"Movie duration out of range")?.to_be_bytes()),
        _=>return Err("Invalid mvhd".into()),
    }
    Ok(m)
}
fn handler_name(h:Option<[u8;4]>)->String{
    match h.as_ref().map(|x|&x[..]) {Some(b"soun")=>"audio".into(),Some(b"vide")=>"video".into(),Some(b"meta")=>"timed metadata".into(),Some(b"hint")=>"hint".into(),Some(x)=>format!("'{}'",String::from_utf8_lossy(x).trim()),None=>"unidentified".into()}
}
fn get<'a>(v:&[B<'a>],tag:&[u8])->Result<&'a[u8]>{v.iter().find(|x|x.0==tag).map(|x|x.1).ok_or_else(||format!("Missing {}",String::from_utf8_lossy(tag)))}
fn opt<'a>(v:&[B<'a>],tag:&[u8])->Option<&'a[u8]>{get(v,tag).ok()}
fn push32(b:&mut Vec<u8>,n:u32){b.extend_from_slice(&n.to_be_bytes());}
fn boxout(tag:&[u8],data:&[u8])->Vec<u8>{let mut v=Vec::with_capacity(data.len()+8);push32(&mut v,(data.len()+8) as u32);v.extend_from_slice(tag);v.extend_from_slice(data);v}
fn full(tag:&[u8],values:&[u32])->Vec<u8>{let mut p=vec![0;4];for &x in values{push32(&mut p,x);}boxout(tag,&p)}
fn count(b:&[u8],at:usize,stride:usize)->Result<usize>{
    let n=u32at(b,at)? as usize;if n>500_000||n.checked_mul(stride).and_then(|n|n.checked_add(at+4)).map_or(true,|x|x>b.len()){return Err("Invalid sample table".into());}Ok(n)
}
/// Handler types whose samples are copied unchanged (sample sizes are real
/// byte sizes, so the layout can be rewritten): QuickTime/ISO timed metadata
/// (iPhone location, orientation, Live Photo still-image time, camera data),
/// timecode, text and subtitles.
const PASSTHROUGH: [&[u8];7]=[b"meta",b"tmcd",b"text",b"sbtl",b"subt",b"clcp",b"subp"];
/// Compressed audio codecs whose packets are stored as whole samples.
/// QuickTime PCM/IMA entries ('sowt', 'twos', 'lpcm', 'ima4', ...) count
/// samples as audio frames of one byte in `stsz` and are refused.
const AUDIO: [&[u8];8]=[b"mp4a",b"ac-3",b"ec-3",b"ac-4",b"alac",b"Opus",b"fLaC",b"apac"];
/// `grown`: set when the video track's final sample durations were repaired
/// (see `settle_final_durations` and `Growth`).
struct Track<'a>{raw:&'a[u8],stbl:&'a[u8],entry:B<'a>,video:bool,kind:[u8;4],samples:Vec<&'a[u8]>,desc:Vec<u32>,dur:Vec<u32>,pts:Vec<i64>,scale:u32,grown:Option<Growth>}
fn track<'a>(raw:&'a[u8],file:&'a[u8])->Result<Track<'a>>{
    let tr=boxes(raw)?;let md=boxes(get(&tr,b"mdia")?)?;let hd=get(&md,b"hdlr")?;
    let typ=hd.get(8..12).ok_or("Invalid handler")?;
    if typ!=b"vide"&&typ!=b"soun"&&!PASSTHROUGH.contains(&typ){return Err(format!("'{}' tracks are not carried by the MP4 writer",String::from_utf8_lossy(typ).trim()));}
    let video=typ==b"vide";let kind:[u8;4]=typ.try_into().unwrap();let mh=get(&md,b"mdhd")?;
    let scale=u32at(mh,if mh.first()==Some(&1){20}else{12})?;if scale==0{return Err("Invalid media timescale".into());}
    let mi=boxes(get(&md,b"minf")?)?;let stbl=get(&mi,b"stbl")?;let st=boxes(stbl)?;
    // Sample encryption and auxiliary information are refused; `subs`
    // (sub-sample sizes, informational) is not encryption: the video track's
    // table is rebuilt without it and other tracks keep it with their samples.
    if st.iter().any(|x|matches!(x.0,b"senc"|b"saiz"|b"saio")){return Err("Encrypted media (sample auxiliary information) is unsupported.".into());}
    let sd=get(&st,b"stsd")?;
    let nd=u32at(sd,4)?;
    if video&&nd!=1{return Err("Multiple video sample descriptions are unsupported.".into());}
    let entries=boxes(sd.get(8..).ok_or("Invalid stsd")?)?;let entry=*entries.first().ok_or("Empty stsd")?;
    if entries.len()!=nd as usize{return Err("Invalid stsd".into());}
    if video&&!matches!(entry.0,b"avc1"|b"avc3"|b"hvc1"|b"hev1"){return Err(format!("Only AVC and HEVC input video is supported (found '{}').",String::from_utf8_lossy(entry.0)));}
    if &kind==b"soun"{for e in &entries{if !AUDIO.contains(&e.0){return Err(format!("audio codec '{}' cannot be copied sample for sample; convert the audio separately if it is needed",String::from_utf8_lossy(e.0).trim()));}}}
    let sz=get(&st,b"stsz")?;let fixed=u32at(sz,4)?;let ns=u32at(sz,8)? as usize;
    if (video&&ns==0)||ns>500_000{return Err("Unsupported sample count".into());}
    if ns==0{return Ok(Track{raw,stbl,entry,video,kind,samples:vec![],desc:vec![],dur:vec![],pts:vec![],scale,grown:None});}
    let mut sizes=Vec::with_capacity(ns);
    for i in 0..ns{sizes.push(if fixed>0{fixed}else{u32at(sz,12+4*i)?} as usize);}
    let sc=get(&st,b"stsc")?;let n=count(sc,4,12)?;if n==0{return Err("Empty chunk map".into());}
    let mut map=Vec::new();for i in 0..n{let p=8+12*i;let a=u32at(sc,p)? as usize;let b=u32at(sc,p+4)? as usize;let di=u32at(sc,p+8)?;
        if b==0||di==0||di>nd||a==0||map.last().is_some_and(|&(prev,_,_)|a<=prev){return Err("Invalid chunk map".into());}map.push((a,b,di));}
    if map[0].0!=1{return Err("Invalid starting chunk".into());}
    let (co,wide)=if let Some(x)=opt(&st,b"stco"){(x,false)}else{(get(&st,b"co64")?,true)};
    let nc=count(co,4,if wide{8}else{4})?;let mut samples=Vec::with_capacity(ns);let mut desc=Vec::with_capacity(ns);let mut m=0;
    for i in 0..nc{while m+1<map.len()&&map[m+1].0<=i+1{m+=1;}
        let offset=if wide{u64at(co,8+8*i)?}else{u32at(co,8+4*i)? as u64};
        let mut off=usize::try_from(offset).map_err(|_|"Chunk outside memory")?;
        for _ in 0..map[m].1{let sz=*sizes.get(samples.len()).ok_or("Sample count mismatch")?;
            let end=off.checked_add(sz).ok_or("Sample overflow")?;
            samples.push(file.get(off..end).ok_or("Sample outside file")?);desc.push(map[m].2);off=end;}
    }
    if samples.len()!=ns{return Err("Sample count mismatch".into());}
    // Only the video track's clock is rebuilt; other tracks keep their tables.
    if !video{return Ok(Track{raw,stbl,entry,video,kind,samples,desc,dur:vec![],pts:vec![],scale,grown:None});}
    let table=get(&st,b"stts")?;let mut dur=Vec::new();
    for i in 0..count(table,4,8)?{let n=u32at(table,8+i*8)? as usize;let d=u32at(table,12+i*8)?;
        if n>ns-dur.len(){return Err("Invalid timing table".into());}dur.extend(std::iter::repeat(d).take(n));}
    if dur.len()!=ns{return Err("Timing count mismatch".into());}
    let mut offsets=vec![0i64;ns];
    if let Some(ct)=opt(&st,b"ctts"){let signed=ct.first()==Some(&1);let mut k=0;
        for i in 0..count(ct,4,8)?{let n=u32at(ct,8+8*i)? as usize;let d=u32at(ct,12+8*i)?;let d=if signed{i64::from(d as i32)}else{i64::from(d)};
            if n>ns-k{return Err("Invalid composition offsets".into());}for o in &mut offsets[k..k+n]{*o=d;}k+=n;}
        if k!=ns{return Err("Composition count mismatch".into());}
    }
    let (before,repaired,header)=(presentation_end(&dur,&offsets),dur.last()==Some(&0),media_duration(mh)?);
    let longer=settle_final_durations(&mut dur,header)?;
    let grown=repaired.then(||Growth{media:longer.unwrap_or(header),old_end:before,new_end:presentation_end(&dur,&offsets)});
    let mut pts=Vec::with_capacity(ns);let mut dts=0i64;for (&d,&o) in dur.iter().zip(&offsets){pts.push(dts+o);dts+=i64::from(d);}
    Ok(Track{raw,stbl,entry,video,kind,samples,desc,dur,pts,scale,grown})
}
/// A video track whose final sample durations were repaired: its media
/// (decode) duration afterwards (larger than the header's when the header left
/// no room), and where its presentation timeline (decode times plus
/// composition offsets) ended before and after the repair, in media ticks.
#[derive(Clone,Copy,Debug,PartialEq)]
struct Growth{media:u64,old_end:i64,new_end:i64}
/// End of the presentation timeline: the latest composition time plus
/// duration over all samples.
fn presentation_end(dur:&[u32],offsets:&[i64])->i64{
    let mut dts=0i64;let mut end=i64::MIN;
    for (&d,&o) in dur.iter().zip(offsets){end=end.max(dts+o+i64::from(d));dts+=i64::from(d);}
    end.max(0)
}
/// `mdhd` duration, versions 0 and 1 (media timescale).
fn media_duration(mdhd:&[u8])->Result<u64>{if mdhd.first()==Some(&1){u64at(mdhd,24)}else{u32at(mdhd,16).map(u64::from)}}
/// Some muxers (phone recorders among them) give the final sample(s) a
/// decode duration of 0 because no later sample ends them. A zero anywhere
/// else is a damaged table. The repair keeps the length the track header
/// (`mdhd`, `header` ticks) already declares whenever that leaves room: the
/// zero samples share the rest, and every duration header stays as it is.
/// Only when the header leaves no room do they take the duration of the last
/// sample that has one; the track is then longer than its headers say, and
/// the new media duration is returned so they can be updated
/// (`grow_track_headers`).
fn settle_final_durations(dur:&mut [u32],header:u64)->Result<Option<u64>>{
    let Some(k)=dur.iter().rposition(|&d|d!=0) else {return Err("Invalid timing table".into())};
    if dur[..k].contains(&0){return Err("Invalid timing table".into());}
    let zeros=(dur.len()-k-1) as u64;if zeros==0{return Ok(None);}
    let known:u64=dur[..=k].iter().map(|&d|u64::from(d)).sum();
    let left=header.saturating_sub(known);
    if left>=zeros{
        if let (Ok(each),Ok(last))=(u32::try_from(left/zeros),u32::try_from(left/zeros+left%zeros)){
            for x in &mut dur[k+1..]{*x=each;}*dur.last_mut().unwrap()=last;return Ok(None);
        }
    }
    let d=dur[k];for x in &mut dur[k+1..]{*x=d;}
    Ok(Some(known+zeros*u64::from(d)))
}
/// Duration headers of a track whose final sample durations were repaired:
/// `mdhd` takes the media duration (`g.media` ticks in the media timescale),
/// and, without an edit list, `tkhd` grows with it. With one, the last edit
/// grows (and `tkhd` with it) only when it stopped where the original
/// presentation timeline (composition offsets included, not the decode
/// duration) ended, i.e. on the zero-length final picture: it then shows that
/// picture for its repaired duration. An edit that stops earlier is an
/// explicit cut, and one that already plays past that end gave the picture a
/// duration of its own; both stay, and so does the track duration. So does an
/// edit whose media rate is not 1x (a dwell or a speed change).
struct Grown{mdhd:Vec<u8>,tkhd:Vec<u8>,elst:Option<Vec<u8>>,track_duration:u64}
fn put_duration(b:&mut [u8],at32:usize,at64:usize,d:u64)->Result<()>{
    match b.first(){
        Some(1)=>b.get_mut(at64..at64+8).ok_or("Truncated duration header")?.copy_from_slice(&d.to_be_bytes()),
        _=>b.get_mut(at32..at32+4).ok_or("Truncated duration header")?.copy_from_slice(&u32::try_from(d).map_err(|_|"Track duration out of range")?.to_be_bytes()),
    }
    Ok(())
}
fn grow_track_headers(trak:&[u8],media_scale:u32,movie_scale:u32,g:Growth)->Result<Grown>{
    let new=g.media;
    let tr=boxes(trak)?;let md=boxes(get(&tr,b"mdia")?)?;
    let mut mdhd=get(&md,b"mdhd")?.to_vec();let old=media_duration(&mdhd)?;put_duration(&mut mdhd,16,24,new)?;
    let mut tkhd=get(&tr,b"tkhd")?.to_vec();
    let old_track=track_duration(trak).ok_or("Invalid tkhd")?;
    let to_movie=|m:u64|(u128::from(m)*u128::from(movie_scale)).div_ceil(u128::from(media_scale.max(1))) as u64;
    let add=to_movie(new.saturating_sub(old));
    let shown=to_movie(u64::try_from(g.new_end.saturating_sub(g.old_end)).unwrap_or(0));
    let mut elst=opt(&tr,b"edts").and_then(|e|boxes(e).ok()).and_then(|e|opt(&e,b"elst")).map(<[u8]>::to_vec);
    let extend=match elst.as_mut(){
        None=>Some(add),
        Some(e)=>{
            let v1=e.first()==Some(&1);let n=u32at(e,4)? as usize;let size=if v1{20}else{12};
            if n==0{Some(add)}else{
                let at=8+(n-1)*size;
                let seg=if v1{u64at(e,at)?}else{u64::from(u32at(e,at)?)};
                let start=if v1{u64at(e,at+8)? as i64}else{i64::from(u32at(e,at+4)? as i32)};
                // Media rate (16.16): only a 1x edit maps its duration onto the
                // media one for one; a dwell or speed change is left as it is.
                let normal=u32at(e,at+if v1{16}else{8})?==0x0001_0000;
                // Stops on the old presentation end (within rounding).
                let end=start.saturating_add(i64::try_from((u128::from(seg)*u128::from(media_scale)/u128::from(movie_scale.max(1))) as u64).unwrap_or(i64::MAX));
                let slack=i64::from(media_scale/movie_scale.max(1))+1;
                let to_end=normal&&start>=0&&shown>0&&end.saturating_add(slack)>=g.old_end&&end<=g.old_end.saturating_add(slack);
                if to_end{let seg=seg+shown;if v1{e[at..at+8].copy_from_slice(&seg.to_be_bytes());}else{e[at..at+4].copy_from_slice(&u32::try_from(seg).map_err(|_|"Edit duration out of range")?.to_be_bytes());}}
                to_end.then_some(shown)
            }
        }
    };
    let track_duration=old_track+extend.unwrap_or(0);
    put_duration(&mut tkhd,20,28,track_duration)?;
    Ok(Grown{mdhd,tkhd,elst,track_duration})
}
fn nal_units(b:&[u8])->Vec<&[u8]>{
    let mut starts=Vec::new();let mut i=0;
    while i+3<=b.len(){if b[i..].starts_with(&[0,0,0,1]){starts.push((i,i+4));i+=4;}else if b[i..].starts_with(&[0,0,1]){starts.push((i,i+3));i+=3;}else{i+=1;}}
    starts.iter().enumerate().filter_map(|(j,&(_,a))|{let z=starts.get(j+1).map_or(b.len(),|v|v.0);if a<z{Some(&b[a..z])}else{None}}).collect()
}
/// Upper bound for the assembled output held in memory.
const MAX_OUTPUT:usize=500*1024*1024;
/// `bytes` totals the encoded samples so far; it is checked per frame so an oversized result fails early.
struct Encoded {samples:Vec<Vec<u8>>,bytes:usize,frames:usize,keys:Vec<u32>,sps:Vec<u8>,pps:Vec<u8>,enc:Encoder,w:u32,h:u32,ow:u32,oh:u32}
impl Encoded {
    fn frame(&mut self,w:u32,h:u32,y:&[u8],u:&[u8],v:&[u8])->Result<()>{
        if w!=self.w||h!=self.h||y.len()!=w as usize*h as usize||u.len()!=y.len()/4||v.len()!=u.len(){return Err("Unsupported picture layout, bit depth or changing dimensions.".into());}
        let scale=|p:&[u8],w:u32,h:u32,ow:u32,oh:u32|->Result<Vec<u8>>{
            if w==ow&&h==oh{return Ok(p.to_vec());}
            let im=GrayImage::from_raw(w,h,p.to_vec()).ok_or("Bad plane stride")?;
            Ok(imageops::resize(&im,ow,oh,imageops::FilterType::Lanczos3).into_raw())
        };
        let f=YuvFrame{width:self.ow as usize,height:self.oh as usize,y:scale(y,w,h,self.ow,self.oh)?,u:scale(u,w/2,h/2,self.ow/2,self.oh/2)?,v:scale(v,w/2,h/2,self.ow/2,self.oh/2)?};
        let au=self.enc.try_encode(&f).map_err(|e|e.to_string())?;
        self.frames+=1;self.take(&au)
    }
    /// Splits encoder output into one sample per picture. With mb-tree the
    /// encoder returns a whole GOP at once (nothing while it fills), so a call may
    /// carry zero or many pictures; SEI travels with the picture that follows it.
    fn take(&mut self,au:&[u8])->Result<()>{
        let mut sample=Vec::new();
        for n in nal_units(au){match n[0]&31{
            7=>{if !self.sps.is_empty()&&self.sps!=n{return Err("Changing encoder SPS".into());}self.sps=n.to_vec();},
            8=>{if !self.pps.is_empty()&&self.pps!=n{return Err("Changing encoder PPS".into());}self.pps=n.to_vec();},
            6=>{push32(&mut sample,n.len() as u32);sample.extend_from_slice(n);},
            t@(1|5)=>{
                if n.get(1).is_some_and(|b|b&0x80==0){return Err("Encoder wrote more than one slice per picture.".into());}
                push32(&mut sample,n.len() as u32);sample.extend_from_slice(n);
                self.bytes+=sample.len();if self.bytes>MAX_OUTPUT{return Err("Output would exceed the 500 MB memory budget. Reduce resolution or raise QP.".into());}
                self.samples.push(std::mem::take(&mut sample));if t==5{self.keys.push(self.samples.len() as u32);}
            },
            _=>{}}}
        if !sample.is_empty(){return Err("Encoder output ended without a picture.".into());}
        if self.samples.len()>self.frames{return Err("Encoder returned more pictures than frames.".into());}
        Ok(())
    }
    /// Codes the frames the encoder still holds; every frame must have come out.
    fn finish(&mut self)->Result<()>{
        let au=self.enc.try_flush().map_err(|e|e.to_string())?;self.take(&au)?;
        if self.samples.len()!=self.frames{return Err("Encoder did not return exactly one picture per frame.".into());}
        Ok(())
    }
}
/// An encode abandoned early (a later frame failed to decode or scale, or the
/// output budget ran out) leaves frames in the mb-tree lookahead; they are thrown
/// away on purpose. After `finish` the queue is empty and this does nothing.
impl Drop for Encoded {fn drop(&mut self){self.enc.discard_pending();}}
fn annex(n:&[u8],out:&mut Vec<u8>){out.extend_from_slice(&[0,0,0,1]);out.extend_from_slice(n);}
fn hvcc(b:&[u8])->Result<(u8,Vec<u8>)>{
    let len=(b.get(21).ok_or("Truncated hvcC")?&3)+1;let arrays=*b.get(22).ok_or("Truncated hvcC")?;let mut p=23;let mut out=Vec::new();
    for _ in 0..arrays{p+=1;let n=u16at(b,p)?;p+=2;for _ in 0..n{let l=u16at(b,p)? as usize;p+=2;annex(b.get(p..p+l).ok_or("Bad HEVC configuration")?,&mut out);p+=l;}}
    Ok((len,out))
}
/// Decide how decoded pictures become 8-bit BT.709-compatible planes, which
/// colour boxes the output carries, and the note that explains it.
/// `deep`: the coded bit depth is above 8 (HEVC Main 10/12).
fn color_plan(c:&[B],deep:bool,s:&Settings)->Result<(Plan,Vec<u8>,Option<String>)>{
    let mut cols=Vec::new();let mut nclx=None;let mut peak=0f32;let mut dolby=None;
    for &(tag,val) in c{
        match tag{
            b"dvcC"|b"dvvC"|b"dvwC"=>{
                // Profile and base-layer compatibility (ETSI TS 103 572): 8.4 is
                // HLG-compatible (iPhone), 8.1 HDR10, 8.2 SDR; 0 = not displayable.
                let profile=val.get(2).map_or(0,|b|b>>1);let compat=val.get(4).map_or(0,|b|b>>4);dolby=Some((profile,compat));
            }
            b"colr"=>{
                if val.len()>=10&&matches!(&val[..4],b"nclx"|b"nclc"){
                    let full=&val[..4]==b"nclx"&&val.get(10).is_some_and(|v|v&128!=0);
                    nclx=Some((u16at(val,4)?,u16at(val,6)?,u16at(val,8)?,full,boxout(tag,val)));
                }else if !s.allow_color_loss{return Err("Video ICC colour profile cannot safely be transferred.".into());}
            }
            b"clli"=>{if let Ok(v)=u16at(val,0){peak=peak.max(f32::from(v));}}
            b"mdcv"=>{if let Ok(v)=u32at(val,16){if peak==0.0{peak=v as f32/10_000.0;}}}
            b"pasp"=>cols.extend(boxout(tag,val)),
            b"clap"=>return Err("Clean-aperture video is not supported; original retained.".into()),
            _=>{}
        }
    }
    if let Some((profile,0))=dolby{
        if !s.allow_color_loss{return Err(format!("Dolby Vision profile {profile} has no standard-compatible base layer; original retained for color safety."));}
    }
    // Without a colour box, a Dolby Vision base layer declares its own signal;
    // other HDR metadata without a colour box leaves the transfer unknown.
    let nclx=nclx.or_else(||match dolby{Some((_,4))=>Some((9,18,9,false,Vec::new())),Some((_,1|6))=>Some((9,16,9,false,Vec::new())),_=>None});
    let Some((prim,trans,matrix,full,raw))=nclx else{
        if peak>0.0&&!s.allow_color_loss{return Err("HDR metadata without a colour description; original retained for color safety.".into());}
        // 10/12-bit video without a colour box may still be HLG or PQ (signalled
        // only in the bitstream VUI, which is not read): do not assume SDR.
        if deep&&!s.allow_color_loss{return Err("High-bit-depth video without a container colour description (it may be HDR); original retained for color safety. Enable Allow color approximation to treat it as SDR.".into());}
        return Ok((Plan::Requantize,cols,None));
    };
    let tag709=boxout(b"colr",&[b'n',b'c',b'l',b'x',0,1,0,1,0,1,0]);
    let transfer=match trans{1|6|14|15=>Some(Transfer::Sdr),2=>Some(Transfer::Sdr),13=>None,16=>Some(Transfer::Pq),18=>Some(Transfer::Hlg),_=>None};
    let wide=prim==9;let sdr_prims=matches!(prim,1|2|5|6);
    let matrix_ok=if wide{matrix==9}else{matches!(matrix,1|2|5|6)};
    let simple_sdr=sdr_prims&&matches!(trans,1|2|6|13)&&matches!(matrix,1|2|5|6);
    if !full&&simple_sdr{cols.extend(raw);return Ok((Plan::Requantize,cols,None));}
    match transfer{
        Some(tf) if !full&&(wide||sdr_prims)&&matrix_ok=>{
            let peak=if peak>0.0{peak}else{1000.0};
            cols.extend(tag709);
            let what=match tf{Transfer::Hlg=>"HDR (HLG, BT.2020)",Transfer::Pq=>"HDR (PQ, BT.2020)",Transfer::Sdr=>"Wide-gamut BT.2020 SDR"};
            let dv=if dolby.is_some(){" Dolby Vision metadata is not carried; the standard base layer was used."}else{""};
            let note=format!("{what} converted to SDR BT.709 for H.264: highlights above reference white are compressed and out-of-gamut colours clipped. This is a display approximation, not HDR-preserving; keep the original for HDR viewing.{dv}");
            Ok((Plan::Convert(Box::new(Converter::new(tf,wide,peak))),cols,Some(note)))
        }
        _ if s.allow_color_loss=>{cols.extend(raw);Ok((Plan::Requantize,cols,None))}
        _=>Err(format!("Unsupported video colour signalling (primaries {prim}, transfer {trans}, matrix {matrix}{}); original retained for color safety.",if full{", full range"}else{""})),
    }
}
/// Lowest H.264 level whose macroblock rate (ITU-T H.264 Table A-1 MaxMBPS)
/// covers the output; the encoder itself only raises the level for frame
/// size, so 1080p60 or 240 fps Slo-mo would otherwise be signalled too low.
fn level_for_rate(w:u32,h:u32,fps:f64)->u8{
    let mbps=f64::from(w.div_ceil(16)*h.div_ceil(16))*fps;
    const MAX:[(u8,f64);11]=[(30,40_500.0),(31,108_000.0),(32,216_000.0),(40,245_760.0),(42,522_240.0),(50,589_824.0),(51,983_040.0),(52,2_073_600.0),(60,4_177_920.0),(61,8_355_840.0),(62,16_711_680.0)];
    MAX.iter().find(|&&(_,m)|mbps<=m*1.001).map_or(62,|&(l,_)|l)
}
/// Durations of the output samples: the H.264 output has no B-frames, so
/// its pictures are stored in presentation order and each sample lasts until
/// the next presented picture. Returns them with the first presentation time.
fn presentation_durations(t:&Track,total:u64)->Result<(Vec<u32>,i64)>{
    let mut pts=t.pts.clone();pts.sort_unstable();let first=*pts.first().ok_or("Empty video track")?;let mut dur=Vec::with_capacity(pts.len());
    for x in pts.windows(2){let d=x[1]-x[0];if d<=0||d>u32::MAX as i64{return Err("Non-monotonic video presentation clock".into());}dur.push(d as u32);}
    let mut last=total as i64-(pts[pts.len()-1]-first);
    // Variable frame rate with reordering: the presentation span can exceed the decode-time total; keep the last-presented frame's own duration.
    if last<=0{let (i,_)=t.pts.iter().enumerate().max_by_key(|&(_,&p)|p).ok_or("Empty video track")?;last=i64::from(t.dur[i]);}
    if last<=0||last>u32::MAX as i64{return Err("Cannot preserve original video duration.".into());}dur.push(last as u32);
    Ok((dur,first))
}
/// Highest rate between consecutive output pictures. `dur` holds the output
/// sample durations; all but the last are intervals between presentation
/// times. The last is the final picture's own duration: it is a neighbour
/// for rounding, but not an interval between pictures.
/// H.264 level limits (Annex A.3.1) apply to every such interval, so a
/// burst of even two fast pictures counts, not the clip average.
///
/// Container timestamps are whole ticks. Rounding one timestamp moves up to
/// a tick from one interval to its neighbour (19 + 21 instead of 20 + 20 at
/// timescale 600 for 30 fps; 2 and 3 alternating for 240 fps), so two
/// neighbouring intervals at most 2 ticks apart are measured by their
/// average, never more than one tick longer than the interval itself.
/// Neighbours further apart are a real change of rate (1 tick beside 8 at
/// timescale 240): there each interval counts as it is.
fn peak_fps(dur:&[u32],scale:u32)->f64{
    let d:Vec<f64>=dur.iter().map(|&x|f64::from(x)).collect();
    (0..d.len().saturating_sub(1)).map(|i|{
        let mut e=d[i];
        let rounding=|n:f64|(n-d[i]).abs()<=2.0;
        if i>0&&rounding(d[i-1]){e=e.max((d[i-1]+d[i])/2.0);}
        if i+1<d.len()&&rounding(d[i+1]){e=e.max((d[i]+d[i+1])/2.0);}
        e.min(d[i]+1.0)
    }).filter(|&e|e>0.0).map(|e|f64::from(scale)/e).fold(0.0,f64::max)
}
/// Memory the mb-tree lookahead may hold (its whole working set, see
/// `lookahead_frame_bytes`). 64 MiB keeps a 40-frame window up to about 640×360,
/// 25 frames at 720p and 11 at 1080p; above that mb-tree is off.
const LOOKAHEAD_BUDGET:usize=64<<20;
/// Shortest lookahead window worth running mb-tree with (x264 veryfast uses 10).
const LOOKAHEAD_MIN:usize=10;
/// Bytes the encoder holds per lookahead frame: its own copy of the 4:2:0
/// frame, mb-tree's full-resolution luma (macroblock-aligned) and half-resolution
/// luma, and per-macroblock cost and propagation arrays (rounded up).
fn lookahead_frame_bytes(w:u32,h:u32)->usize{
    let (w,h)=(w as usize,h as usize);let (mw,mh)=(w.div_ceil(16),h.div_ceil(16));
    let luma=mw*16*mh*16;
    w*h*3/2+luma+luma/4+mw*mh*64
}
/// How the encoder looks for motion (see docs/engineering.md, "Video motion").
/// Full-pel candidates are compared by SAD and only the sub-pel refinement and
/// mode decision pay for SATD, as in x264; the encoder's default runs every
/// full-pel step through SATD, which costs time and, measured, also bits.
/// mb-tree (temporal adaptive QP) spends bits where later frames reference
/// them, with its window bounded by `LOOKAHEAD_BUDGET`.
fn motion_settings(cfg:&mut EncoderConfig,ow:u32,oh:u32){
    rusty_h264_encoder::set_me_sadfp_mode(2);
    let window=(LOOKAHEAD_BUDGET/lookahead_frame_bytes(ow,oh)).min(40);
    cfg.mbtree=window>=LOOKAHEAD_MIN;
    if cfg.mbtree{cfg.lookahead=window as u32;}
}
fn encode(t:&Track,s:&Settings)->Result<(Encoded,Vec<u32>,i64,Vec<u8>,Option<String>)>{
    let b=t.entry.1;let w=u16at(b,24)? as u32;let h=u16at(b,26)? as u32;
    if w==0||h==0||w%2!=0||h%2!=0||w.max(h)>4096||u64::from(w)*u64::from(h)>9_000_000{return Err("Video must be even-sized and no larger than 4K.".into());}
    let c=boxes(b.get(78..).ok_or("Truncated visual sample entry")?)?;
    // hvcC byte 17: bitDepthLumaMinus8 (ISO/IEC 14496-15 8.3.3.1.2).
    let deep=matches!(t.entry.0,b"hvc1"|b"hev1")&&get(&c,b"hvcC").ok().and_then(|v|v.get(17)).is_some_and(|b|b&7!=0);
    let (plan,cols,color_note)=color_plan(&c,deep,s)?;
    let (ow,oh)=dimensions(w,h,s.video_max_edge);let (ow,oh)=(ow.max(2)&!1,oh.max(2)&!1);
    let total:u64=t.dur.iter().map(|&x|u64::from(x)).sum();
    let fps=t.samples.len() as f64*t.scale as f64/total as f64;
    // 240 fps: iPhone Slo-mo records at 120 or 240 fps.
    if fps<1.0||fps>240.5||total as f64/t.scale as f64>600.0{return Err("Supported video range: 1–240 fps, up to 10 minutes.".into());}
    let mut cfg=EncoderConfig::new(ow as usize,oh as usize);cfg.qp=s.video_qp;cfg.bitrate=s.video_bitrate;cfg.framerate=fps as f32;cfg.gop_size=(fps*2.0).round() as u32;cfg.bframes=0;cfg.preset=match s.video_preset.as_str(){"fast"=>Preset::Fast,"quality"=>Preset::Quality,_=>Preset::Balanced};
    motion_settings(&mut cfg,ow,oh);
    let (dur,first)=presentation_durations(t,total)?;
    cfg.level_idc=cfg.level_idc.max(level_for_rate(ow,oh,peak_fps(&dur,t.scale).max(fps)));
    let enc=Encoder::new(cfg).map_err(|e|e.to_string())?;
    let mut out=Encoded{samples:vec![],bytes:0,frames:0,keys:vec![],sps:vec![],pps:vec![],enc,w,h,ow,oh};
    if matches!(t.entry.0,b"avc1"|b"avc3"){
        let avc=get(&c,b"avcC")?;
        let length_size=(avc.get(4).ok_or("Truncated avcC")?&3)+1;
        let mut pos=6;let mut initial=Vec::new();
        let ns=avc.get(5).ok_or("Truncated avcC")?&31;
        for _ in 0..ns{let l=u16at(avc,pos)? as usize;pos+=2;annex(avc.get(pos..pos+l).ok_or("Invalid SPS")?,&mut initial);pos+=l;}
        let np=*avc.get(pos).ok_or("Missing PPS")?;pos+=1;
        for _ in 0..np{let l=u16at(avc,pos)? as usize;pos+=2;annex(avc.get(pos..pos+l).ok_or("Invalid PPS")?,&mut initial);pos+=l;}
        let mut d=rust_h264::decoder::OrderedDecoder::new();
        for n in rust_h264::nal::parse_annex_b(&initial){d.decode_nal(&n).map_err(|e|format!("AVC decode: {e:?}"))?;}
        for sample in &t.samples{for n in rust_h264::nal::parse_avcc(sample,length_size as _){for f in d.decode_nal(&n).map_err(|e|format!("AVC decode: {e:?}"))?{
            let p=video_tone::apply(&plan,f.width as u32,f.height as u32,8,Some((&f.y,&f.u,&f.v)),None)?;let (y,u,v)=p.get();
            out.frame(f.width as u32,f.height as u32,y,u,v)?;
        }}}
        for f in d.flush(){let p=video_tone::apply(&plan,f.width as u32,f.height as u32,8,Some((&f.y,&f.u,&f.v)),None)?;let (y,u,v)=p.get();out.frame(f.width as u32,f.height as u32,y,u,v)?;}
    }else{
        let (len,init)=hvcc(get(&c,b"hvcC")?)?;
        let mut d=rust_h265::Decoder::new().with_display_order();
        for n in rust_h265::parse_annex_b(&init){d.decode_nal(&n).map_err(|e|format!("HEVC config: {e:?}"))?;}
        macro_rules! frame {($f:expr)=>{{let f=$f;
            if f.chroma_format_idc!=1{return Err("Only 4:2:0 video is supported (this clip uses 4:2:2 or 4:4:4 chroma).".into());}
            let y8=match (f.y.as_u8(),f.u.as_u8(),f.v.as_u8()){(Some(y),Some(u),Some(v))=>Some((y,u,v)),_=>None};
            let y16=match (f.y.as_u16(),f.u.as_u16(),f.v.as_u16()){(Some(y),Some(u),Some(v))=>Some((y,u,v)),_=>None};
            let p=video_tone::apply(&plan,f.width,f.height,f.bit_depth,y8,y16)?;let (y,u,v)=p.get();
            out.frame(f.width,f.height,y,u,v)?;}}}
        for sample in &t.samples{for n in rust_h265::parse_hvcc(sample,len){d.decode_nal(&n).map_err(|e|format!("HEVC decode: {e:?}"))?;}
            while let Some(f)=d.next_output(){frame!(f);}}
        while let Some(f)=d.flush(){frame!(f);}
    }
    out.finish()?;
    if out.samples.len()!=t.samples.len()||out.sps.len()<4||out.pps.is_empty(){return Err("Decoded frame count differs from source; original retained.".into());}
    Ok((out,dur,first,cols,color_note))
}
fn sample_entry(t:&Track,e:&Encoded,cols:&[u8])->Result<Vec<u8>>{
    let mut b=t.entry.1[..78].to_vec();b[24..26].copy_from_slice(&(e.ow as u16).to_be_bytes());b[26..28].copy_from_slice(&(e.oh as u16).to_be_bytes());
    b[42..74].fill(0);let label=b"Medafold AVC";b[42]=label.len() as u8;b[43..43+label.len()].copy_from_slice(label);
    let mut avc=vec![1,e.sps[1],e.sps[2],e.sps[3],255,225];avc.extend_from_slice(&(e.sps.len() as u16).to_be_bytes());avc.extend_from_slice(&e.sps);avc.push(1);avc.extend_from_slice(&(e.pps.len() as u16).to_be_bytes());avc.extend_from_slice(&e.pps);
    b.extend(boxout(b"avcC",&avc));b.extend_from_slice(cols);
    let mut sd=vec![0,0,0,0,0,0,0,1];sd.extend(boxout(b"avc1",&b));Ok(boxout(b"stsd",&sd))
}
fn timing(d:&[u32])->Vec<u8>{let mut runs:Vec<(u32,u32)>=vec![];for &x in d{if let Some((n,v))=runs.last_mut(){if *v==x{*n+=1;continue;}}runs.push((1,x));}let mut a=vec![runs.len() as u32];for (n,d) in runs{a.extend([n,d]);}full(b"stts",&a)}
fn rewrite_track(t:&Track,offsets:&[u32],sizes:&[u32],new:Option<(&Encoded,&[u32],i64,&[u8])>,gone:&[u32],enable:bool,grown:Option<&Grown>)->Result<Vec<u8>>{
    let mut st=Vec::new();let old=boxes(t.stbl)?;
    if let Some((e,d,first,cols))=new{st.extend(sample_entry(t,e,cols)?);st.extend(timing(d));
        if first!=0{if first<i32::MIN as i64||first>i32::MAX as i64{return Err("Composition offset out of range".into());}let mut c=vec![1,0,0,0];for x in [1,sizes.len() as u32,first as i32 as u32]{push32(&mut c,x);}st.extend(boxout(b"ctts",&c));}
        let mut k=vec![e.keys.len() as u32];k.extend_from_slice(&e.keys);st.extend(full(b"stss",&k));
    }else{for (tag,v) in old{if !matches!(tag,b"stco"|b"co64"|b"stsc"|b"stsz"){st.extend(boxout(tag,v));}}}
    // One sample per chunk; a new stsc run starts where the description index changes.
    let mut runs=vec![];let mut last=0;
    for i in 0..sizes.len(){let di=if new.is_some(){1}else{t.desc[i]};if di!=last{runs.extend([i as u32+1,1,di]);last=di;}}
    let mut sc=vec![(runs.len()/3) as u32];sc.extend(runs);
    let mut a=vec![offsets.len() as u32];a.extend_from_slice(offsets);st.extend(full(b"stco",&a));st.extend(full(b"stsc",&sc));
    let mut a=vec![0,sizes.len() as u32];a.extend_from_slice(sizes);st.extend(full(b"stsz",&a));
    // QuickTime track aperture dimensions describe the source pixels.
    let resized=new.is_some_and(|(e,..)|e.ow!=e.w||e.oh!=e.h);
    let mut tr=vec![];for (tag,v) in boxes(t.raw)?{
        if resized&&tag==b"tapt"{continue;}
        if tag==b"tref"&&!gone.is_empty(){if let Some(r)=filter_tref(v,gone)?{tr.extend(boxout(tag,&r));}continue;}
        if tag==b"tkhd"&&(enable||grown.is_some()){let mut h=grown.map_or_else(||v.to_vec(),|g|g.tkhd.clone());if enable{if let Some(f)=h.get_mut(3){*f|=3;}}tr.extend(boxout(tag,&h));continue;}
        if tag==b"edts"{if let Some(e)=grown.and_then(|g|g.elst.as_ref()){let mut ed=vec![];for (tag,v) in boxes(v)?{ed.extend(boxout(tag,if tag==b"elst"{e}else{v}));}tr.extend(boxout(b"edts",&ed));continue;}}
        if tag!=b"mdia"{tr.extend(boxout(tag,v));continue;}
        let mut md=vec![];for (tag,v) in boxes(v)?{
            if tag==b"mdhd"{if let Some(g)=grown{md.extend(boxout(tag,&g.mdhd));continue;}}
            if tag!=b"minf"{md.extend(boxout(tag,v));continue;}
            let mut mi=vec![];for (tag,v) in boxes(v)?{mi.extend(boxout(tag,if tag==b"stbl"{&st}else{v}));}md.extend(boxout(b"minf",&mi));
        }tr.extend(boxout(b"mdia",&md));
    }Ok(boxout(b"trak",&tr))
}
fn movie_creation_time(mvhd: &[u8]) -> Option<i64> {
    let seconds = match mvhd.first()? {
        0 => u64::from(u32at(mvhd, 4).ok()?),
        1 => u64at(mvhd, 4).ok()?,
        _ => return None,
    };
    if seconds == 0 { return None; }
    let unix = i64::try_from(seconds).ok()?.checked_sub(2_082_844_800)?;
    // Limit dates to the representable, practical media provenance range.
    if (-2_082_844_800..=253_402_300_799).contains(&unix) { Some(unix) } else { None }
}
/// Per-sample decode durations of a pass-through track, used only to interleave
/// its samples with the video. Lenient: an unreadable table yields fewer entries,
/// and the remaining samples are placed at the last known decode time.
fn sample_durations(t:&Track)->Vec<u32>{
    let mut out=Vec::new();
    let Some(table)=boxes(t.stbl).ok().and_then(|st|opt(&st,b"stts")) else{return out};
    let Ok(n)=count(table,4,8) else{return out};
    for i in 0..n{let (Ok(c),Ok(d))=(u32at(table,8+i*8),u32at(table,12+i*8)) else{break};
        let c=(c as usize).min(t.samples.len().saturating_sub(out.len()));out.extend(std::iter::repeat_n(d,c));}
    out
}
pub fn convert(bytes:&[u8],ext:&str,s:&Settings)->Result<Output>{
    let (top,tail_note)=top_boxes(bytes)?;if opt(&top,b"moof").is_some(){return Err("Fragmented MP4 not supported.".into());}
    let moov=boxes(get(&top,b"moov").map_err(|_|"No movie header (moov) found: the file is not a complete MP4/MOV movie, or it is damaged.")?)?;
    let movie_created_unix = opt(&moov, b"mvhd").and_then(movie_creation_time);
    if opt(&moov,b"mvex").is_some(){return Err("Fragmented movie not supported.".into());}
    // The output is a new file and the original is never changed, so a track
    // that cannot be carried safely (an unsupported audio codec, an auxiliary
    // video track such as Cinematic disparity, an unknown handler) is left out
    // with a note instead of failing the whole movie. The main video track is
    // the first enabled one that can be read.
    let traks:Vec<&[u8]>=moov.iter().filter(|x|x.0==b"trak").map(|x|x.1).collect();
    let is_video=|t:&&[u8]|handler(t)==Some(*b"vide");
    let main=traks.iter().position(|t|is_video(t)&&enabled(t)&&track(t,bytes).is_ok())
        .or_else(||traks.iter().position(|t|is_video(t)&&track(t,bytes).is_ok()));
    let Some(main)=main else {
        return Err(match traks.iter().find(|t|is_video(t)) {
            Some(t)=>track(t,bytes).err().unwrap_or_else(||"Unreadable video track.".into()),
            None=>"No video track found: the file contains no video to convert.".into(),
        });
    };
    let mut keep=vec![true;traks.len()];let mut dropped:Vec<String>=vec![];
    for (i,t) in traks.iter().enumerate(){
        let h=handler(t);
        if is_video(t)&&i!=main {keep[i]=false;dropped.push(format!("additional {} video track (for example depth, disparity or a second angle)",if enabled(t){"enabled"}else{"disabled"}));continue;}
        if let Err(e)=track(t,bytes){keep[i]=false;dropped.push(format!("{} track ({})",handler_name(h),e.trim_end_matches('.')));}
    }
    let refs:Vec<(Option<u32>,Vec<u32>)>=traks.iter().map(|t|(track_id(t),tref_ids(t))).collect();
    for i in settle_dependencies(&mut keep,main,&refs){dropped.push(format!("{} track that belongs to a left-out track",handler_name(handler(traks[i]))));}
    let gone:Vec<u32>=traks.iter().zip(&keep).filter(|x|!*x.1).filter_map(|(t,_)|track_id(t)).collect();
    let mut tracks=vec![];for (i,t) in traks.iter().enumerate(){if keep[i]{tracks.push(track(t,bytes)?);}}
    // The only video track must play: one that was disabled is enabled.
    let enable_main=!enabled(traks[main]);
    // Movie duration: the longest track that stays (in the movie timescale).
    let v=tracks.iter().find(|t|t.video).ok_or("No readable video track.")?;
    // Repaired final-sample timing made the video longer than its headers: grow them.
    let mvhd=get(&moov,b"mvhd")?;let movie_scale=u32at(mvhd,if mvhd.first()==Some(&1){20}else{12})?;
    let grown=match v.grown{Some(n)=>Some(grow_track_headers(traks[main],v.scale,movie_scale,n)?),None=>None};
    // Movie duration: the longest track that stays (in the movie timescale), when
    // tracks were left out or the video track grew; never shorter than before
    // unless tracks were left out.
    let movie_duration=if gone.is_empty()&&grown.is_none(){None}else{
        let longest=traks.iter().enumerate().zip(&keep).filter(|x|*x.1).filter_map(|((i,t),_)|if i==main{grown.as_ref().map(|g|g.track_duration).or_else(||track_duration(t))}else{track_duration(t)}).max();
        let before=if mvhd.first()==Some(&1){u64at(mvhd,24).ok()}else{u32at(mvhd,16).ok().map(u64::from)};
        if gone.is_empty(){longest.max(before)}else{longest}
    };
    let (e,d,first,cols,color_note)=encode(v,s)?;
    let ftyp=boxout(b"ftyp",b"isom\0\0\x02\0isomiso2avc1mp41");
    let track_samples:Vec<Vec<&[u8]>>=tracks.iter().map(|t|if t.video{e.samples.iter().map(Vec::as_slice).collect()}else{t.samples.clone()}).collect();
    let media_len:usize=track_samples.iter().flatten().map(|x|x.len()).sum();
    // Fast start: moov precedes mdat so playback can begin before the whole file is read. Samples are
    // interleaved by decode time so a progressive reader gets audio and video together. Chunk offsets
    // depend on the moov size, which does not depend on the offset values: build once to measure, once to write.
    let mut order:Vec<(f64,usize,usize)>=Vec::with_capacity(track_samples.iter().map(Vec::len).sum());
    for (ti,t) in tracks.iter().enumerate(){let durations=if t.video{d.clone()}else{sample_durations(t)};let mut dts=0u64;
        for si in 0..track_samples[ti].len(){order.push((dts as f64/f64::from(t.scale.max(1)),ti,si));dts+=u64::from(durations.get(si).copied().unwrap_or(0));}}
    order.sort_by(|a,b|a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut relative:Vec<Vec<usize>>=track_samples.iter().map(|s|vec![0;s.len()]).collect();let mut at=0usize;
    for &(_,ti,si) in &order{relative[ti][si]=at;at+=track_samples[ti][si].len();}
    let build_moov=|base:usize|->Result<Vec<u8>>{
        let mut rebuilt=vec![];
        for (ti,(t,samples)) in tracks.iter().zip(&track_samples).enumerate(){
            let mut offsets=Vec::with_capacity(samples.len());let mut sizes=Vec::with_capacity(samples.len());
            for (si,x) in samples.iter().enumerate(){offsets.push(u32::try_from(base+relative[ti][si]).map_err(|_|"Output too large for 32-bit offsets")?);sizes.push(x.len() as u32);}
            rebuilt.push(rewrite_track(t,&offsets,&sizes,if t.video{Some((&e,&d,first,&cols))}else{None},&gone,t.video&&enable_main,if t.video{grown.as_ref()}else{None})?);
        }
        let mut m=vec![];let mut i=0;let mut k=0;
        for &(tag,v) in &moov{if tag==b"trak"{if keep[k]{m.extend_from_slice(&rebuilt[i]);i+=1;}k+=1;}
            else if tag==b"mvhd"&&movie_duration.is_some(){m.extend(boxout(tag,&with_duration(v,movie_duration.unwrap_or(0))?));}
            else if s.preserve_metadata||!matches!(tag,b"udta"|b"meta"){m.extend(boxout(tag,v));}}
        Ok(boxout(b"moov",&m))
    };
    let moov_len=build_moov(0)?.len();
    if ftyp.len()+moov_len+8+media_len>MAX_OUTPUT{return Err("Output would exceed the 500 MB memory budget.".into());}
    let moov_box=build_moov(ftyp.len()+moov_len+8)?;debug_assert_eq!(moov_box.len(),moov_len);
    let mut result=Vec::with_capacity(ftyp.len()+moov_box.len()+8+media_len);
    result.extend_from_slice(&ftyp);result.extend_from_slice(&moov_box);
    push32(&mut result,u32::try_from(media_len+8).map_err(|_|"Output too large")?);result.extend_from_slice(b"mdat");
    for &(_,ti,si) in &order{result.extend_from_slice(track_samples[ti][si]);}
    let audio=if tracks.iter().any(|t|&t.kind==b"soun"){"audio samples copied unchanged"}else{"no audio track"};
    let mut notes=vec![format!("H.264 MP4; {audio}. Original movie timing, rotation and edit lists retained."),"Container tags preserved where possible; codec-specific metadata is not transferred. Video quality is QP-based, not objectively verified.".into()];
    let mut kinds:Vec<String>=tracks.iter().filter(|t|PASSTHROUGH.contains(&&t.kind[..])).map(|t|match &t.kind{b"meta"=>"timed metadata".to_string(),b"tmcd"=>"timecode".into(),_=>"text/subtitle".into()}).collect();
    kinds.dedup();
    if !kinds.is_empty(){notes.push(format!("{} track(s) copied sample for sample with their original timing.",kinds.join(", ")));}
    let codecs:Vec<String>=tracks.iter().filter(|t|&t.kind==b"soun"&&t.entry.0!=b"mp4a").map(|t|String::from_utf8_lossy(t.entry.0).trim().to_string()).collect();
    if !codecs.is_empty(){notes.push(format!("Audio codec {} copied unchanged; browser playback support varies.",codecs.join(", ")));}
    if let Some(n)=color_note{notes.push(n);}
    // Losses come from the final set of left-out tracks, after dependency resolution.
    let removed=|h:&[u8;4]|traks.iter().zip(&keep).filter(|(t,k)|!**k&&handler(t)==Some(*h)).count();
    let (audio_gone,audio_kept)=(removed(b"soun"),tracks.iter().filter(|t|&t.kind==b"soun").count());
    let mut losses=vec![];
    if audio_gone>0&&audio_kept>0{losses.push("audio_partial".to_string());}
    if removed(b"vide")>0{losses.push("video".to_string());}
    if audio_gone>0&&audio_kept==0{losses.push("audio".to_string());notes.insert(0,"WARNING: the new file has NO AUDIO. The original's audio track could not be carried; keep the original if you need the sound.".into());}
    if !dropped.is_empty(){notes.push(format!("Left out of the new file: {}. The original keeps them.",dropped.join("; ")));}
    if enable_main{notes.push("The converted video track was marked disabled in the original and is enabled in the new file so that players show it.".into());}
    if let Some(n)=tail_note{notes.push(n);}
    if s.allow_color_loss{notes.push("Color approximation permitted; full-range or unusual colour inputs may look different.".into());}
    if !cols.windows(4).any(|w|w==b"colr"){notes.push("No supported explicit video color tag; player defaults apply.".into());}
    if e.ow!=e.w||e.oh!=e.h{notes.push("Resized video; original track display geometry retained.".into());}
    let _ = ext;
    let skipped=false;
    if result.len()>=bytes.len(){notes.push("Encoded output is not smaller than source; retained for review. File size does not cancel processing.".into());}
    Ok(Output{bytes:if skipped{vec![]}else{result},info:Info{extension:"mp4".into(),width:e.ow,height:e.oh,notes,psnr:None,skipped,metadata: Some(MetadataSummary { movie_created_unix, ..Default::default() }),photo_audit:None,losses}})
}
#[cfg(test)]mod tests{use super::*;#[test]fn invalid_boxes(){assert!(boxes(b"\0\0\0\x40abcd").is_err());}
#[test]fn failing_after_buffered_frames_drops_cleanly(){
    // mb-tree holds valid frames in the lookahead; a bad frame then ends the
    // encode with an error before `finish`. Dropping must not trip the encoder's
    // forgotten-flush debug assertion (this test runs in debug).
    let (w,h)=(64u32,48u32);let mut cfg=EncoderConfig::new(w as usize,h as usize);cfg.bframes=0;cfg.gop_size=50;motion_settings(&mut cfg,w,h);
    assert!(cfg.mbtree&&cfg.lookahead>=LOOKAHEAD_MIN as u32);
    let mut out=Encoded{samples:vec![],bytes:0,frames:0,keys:vec![],sps:vec![],pps:vec![],enc:Encoder::new(cfg).unwrap(),w,h,ow:w,oh:h};
    let (y,c)=(vec![100u8;(w*h) as usize],vec![128u8;(w*h/4) as usize]);
    for _ in 0..5{out.frame(w,h,&y,&c,&c).unwrap();}
    assert!(out.samples.is_empty(),"frames should still be buffered");
    assert!(out.frame(w,h,&y[1..],&c,&c).is_err());
    drop(out);
}
#[test]fn lookahead_window_fits_the_memory_budget(){
    for (w,h,want) in [(640,360,40),(1280,720,24),(1920,1080,10),(3840,2160,0)]{
        let mut cfg=EncoderConfig::new(w as usize,h as usize);motion_settings(&mut cfg,w,h);
        let got=if cfg.mbtree{cfg.lookahead}else{0};assert_eq!(got,want,"{w}x{h}");
        assert!(got as usize*lookahead_frame_bytes(w,h)<=LOOKAHEAD_BUDGET);
    }
}
#[test]fn zero_final_durations_follow_the_track_header(){
    // The header leaves room: the zero samples share it, headers stay (Ok(None)).
    let mut d=vec![20,20,0];assert_eq!(settle_final_durations(&mut d,60).unwrap(),None);assert_eq!(d,vec![20,20,20]);
    let mut d=vec![20,19,0,0];assert_eq!(settle_final_durations(&mut d,80).unwrap(),None);assert_eq!(d,vec![20,19,20,21]);
    // No room (header = known samples only): previous duration, and the track grows.
    let mut d=vec![20,20,0];assert_eq!(settle_final_durations(&mut d,40).unwrap(),Some(60));assert_eq!(d,vec![20,20,20]);
    let mut d=vec![20,20,0];assert_eq!(settle_final_durations(&mut d,0).unwrap(),Some(60));
    // Nothing to repair.
    let mut d=vec![20,21];assert_eq!(settle_final_durations(&mut d,10).unwrap(),None);assert_eq!(d,vec![20,21]);
    assert!(settle_final_durations(&mut [20,0,20],60).is_err());assert!(settle_final_durations(&mut [0,0],60).is_err());
}
#[test]fn grown_tracks_update_their_duration_headers(){
    // trak: tkhd v0 (duration 40 at movie timescale 600), optional edts, mdia/mdhd v0 (duration 40 at 600).
    let tkhd=|d:u32|{let mut t=vec![0u8;84];t[20..24].copy_from_slice(&d.to_be_bytes());t};
    let mdhd={let mut m=vec![0u8;24];m[12..16].copy_from_slice(&600u32.to_be_bytes());m[16..20].copy_from_slice(&40u32.to_be_bytes());m};
    let elst=|entries:&[(u32,i32)]|{let mut e=vec![0,0,0,0];e.extend((entries.len() as u32).to_be_bytes());for &(seg,t) in entries{e.extend(seg.to_be_bytes());e.extend(t.to_be_bytes());e.extend([0,1,0,0]);}e};
    let trak=|edts:Option<Vec<u8>>|[boxout(b"tkhd",&tkhd(40)),edts.map(|e|boxout(b"edts",&boxout(b"elst",&e))).unwrap_or_default(),boxout(b"mdia",&boxout(b"mdhd",&mdhd))].concat();
    let dur=|b:&[u8],at:usize|u32::from_be_bytes(b[at..at+4].try_into().unwrap());
    // No edit list: media and track durations grow by the repaired 20 ticks.
    // Without composition offsets presentation and decode timelines match: 40 -> 60.
    let plain=Growth{media:60,old_end:40,new_end:60};
    let g=grow_track_headers(&trak(None),600,600,plain).unwrap();
    assert_eq!((dur(&g.mdhd,16),dur(&g.tkhd,20),g.track_duration),(60,60,60));assert!(g.elst.is_none());
    // An empty edit then one that plays the media to its end: the last edit grows too.
    let g=grow_track_headers(&trak(Some(elst(&[(10,-1),(40,0)]))),600,600,plain).unwrap();
    assert_eq!(g.track_duration,60);let e=g.elst.unwrap();assert_eq!((dur(&e,20),dur(&e,8)),(60,10));
    // A different movie timescale (1000 vs media 600): 20 media ticks are 34 movie ticks (rounded up).
    let g=grow_track_headers(&trak(None),600,1000,plain).unwrap();assert_eq!(g.track_duration,74);
    // An edit that stops before the end is an explicit cut: it and the track duration stay.
    let g=grow_track_headers(&trak(Some(elst(&[(20,0)]))),600,600,plain).unwrap();
    assert_eq!((dur(&g.mdhd,16),g.track_duration),(60,40));assert_eq!(dur(g.elst.as_ref().unwrap(),8),20);
    // Composition offsets: decode times 0,20,40 (the last sample's duration
    // was 0), presented at 0,60,40, so the presentation ran to 80 while the
    // decode (mdhd) duration was 40. A 40-tick edit from 0 reaches the decode
    // end but is an intentional trim of the presentation: it stays.
    let offsets=[0i64,40,0];
    let (before,after)=(presentation_end(&[20,20,0],&offsets),presentation_end(&[20,20,20],&offsets));assert_eq!((before,after),(80,80));
    let reordered=Growth{media:60,old_end:before,new_end:after};
    let g=grow_track_headers(&trak(Some(elst(&[(40,0)]))),600,600,reordered).unwrap();
    assert_eq!((dur(&g.mdhd,16),g.track_duration,dur(g.elst.as_ref().unwrap(),8)),(60,40,40));
    // A shorter trim of the same kind stays as well.
    let mut short=trak(Some(elst(&[(20,0)])));short[28..32].copy_from_slice(&20u32.to_be_bytes());
    let g=grow_track_headers(&short,600,600,Growth{media:40,old_end:60,new_end:80}).unwrap();
    assert_eq!((g.track_duration,dur(g.elst.as_ref().unwrap(),8)),(20,20));
    // An edit that starts after the B-frame delay (media_time 20) and plays the
    // whole presentation (decode end 40, presentation end 60) grows by what the
    // repair added to the presentation, not by the decode growth.
    let g=grow_track_headers(&trak(Some(elst(&[(40,20)]))),600,600,Growth{media:60,old_end:60,new_end:80}).unwrap();
    assert_eq!((g.track_duration,dur(g.elst.as_ref().unwrap(),8)),(60,60));
    // The header had room (media stays 40) but the edit stopped on the
    // zero-length final picture (presentation end 20 -> 40): the edit grows.
    let mut stop=trak(Some(elst(&[(20,0)])));stop[28..32].copy_from_slice(&20u32.to_be_bytes());
    let g=grow_track_headers(&stop,600,600,Growth{media:40,old_end:20,new_end:40}).unwrap();
    assert_eq!((dur(&g.mdhd,16),g.track_duration,dur(g.elst.as_ref().unwrap(),8)),(40,40,40));
    // An edit already playing past that end gave the picture its time: it stays.
    let g=grow_track_headers(&trak(Some(elst(&[(40,0)]))),600,600,Growth{media:40,old_end:20,new_end:40}).unwrap();
    assert_eq!((g.track_duration,dur(g.elst.as_ref().unwrap(),8)),(40,40));
    // Media rate other than 1x: a half-speed edit of 40 movie ticks plays 20
    // media ticks, stopping on the old end only if read as 1x. It stays.
    let rated=|seg:u32,rate:u32|{let mut e=elst(&[(seg,0)]);e[16..20].copy_from_slice(&rate.to_be_bytes());e};
    for rate in [0x8000,0,0x2_0000]{
        let g=grow_track_headers(&trak(Some(rated(40,rate))),600,600,Growth{media:60,old_end:40,new_end:60}).unwrap();
        assert_eq!((g.track_duration,dur(g.elst.as_ref().unwrap(),8)),(40,40),"rate {rate:#x}");
    }
    // The same edit at 1x grows, so the rate is what keeps the others.
    let g=grow_track_headers(&trak(Some(rated(40,0x1_0000))),600,600,Growth{media:60,old_end:40,new_end:60}).unwrap();
    assert_eq!((g.track_duration,dur(g.elst.as_ref().unwrap(),8)),(60,60));
}
#[test]fn quicktime_zero_terminators_are_not_boxes(){
    let two=[boxout(b"colr",b"nclx\0\x01\0\x01\0\x01"),boxout(b"pasp",&[0,0,0,1,0,0,0,1])].concat();
    let want=boxes(&two).unwrap();assert_eq!(want.len(),2);
    for pad in [&[0u8;4][..],&[0;1],&[0;7],&[0;8],&[0;12]]{assert_eq!(boxes(&[&two[..],pad].concat()).unwrap(),want);}
    // Leftover bytes that are not zero are damage, as before.
    assert!(boxes(&[&two[..],&[0,0,0,9]].concat()).unwrap_err().contains("Truncated MP4 box"));
    assert!(boxes(&[&two[..],&[0,0,0,0,b'x']].concat()).is_err());
    assert!(boxes(&[0;4]).unwrap().is_empty());
}#[test]fn roundtrip_box(){let b=boxout(b"test",b"abc");assert_eq!(boxes(&b).unwrap()[0],(&b"test"[..],&b"abc"[..]));}#[test]fn deep_video_without_colour_box_fails_closed(){
    let s=Settings::default();
    assert!(matches!(color_plan(&[],false,&s),Ok((Plan::Requantize,_,None))));
    assert!(color_plan(&[],true,&s).unwrap_err().contains("may be HDR"));
    let lossy=Settings{allow_color_loss:true,..Settings::default()};
    assert!(matches!(color_plan(&[],true,&lossy),Ok((Plan::Requantize,_,None))));
    let hlg=[0u8,9,0,18,0,9,0];let c=[(&b"colr"[..],&[b"nclx".as_slice(),&hlg].concat()[..])];
    assert!(matches!(color_plan(&c,true,&s),Ok((Plan::Convert(_),_,Some(_)))));
}#[test]fn dependent_tracks_follow_left_out_tracks(){
    // 0 main video (tmcd 3), 1 second angle (tmcd 4, left out), 2 audio,
    // 3/4 timecode, 5 timed metadata describing track 2 (the second angle),
    // 6 metadata describing the main video and the second angle.
    let refs=vec![(Some(1),vec![4]),(Some(2),vec![5]),(Some(3),vec![]),(Some(4),vec![]),(Some(5),vec![]),(Some(6),vec![2]),(Some(7),vec![1,2])];
    let mut keep=vec![true,false,true,true,true,true,true];
    let mut gone=settle_dependencies(&mut keep,0,&refs);gone.sort();
    assert_eq!(gone,vec![4,5]);
    assert_eq!(keep,vec![true,false,true,true,false,false,true]);
    // Nothing left out: nothing changes.
    let mut all=vec![true;7];assert!(settle_dependencies(&mut all,0,&refs).is_empty());
    let f=filter_tref(&boxout(b"cdsc",&[0,0,0,1,0,0,0,2]),&[2]).unwrap().unwrap();
    assert_eq!(boxes(&f).unwrap(),vec![(&b"cdsc"[..],&[0u8,0,0,1][..])]);
    assert!(filter_tref(&boxout(b"tmcd",&[0,0,0,5]),&[5]).unwrap().is_none());
    let mvhd=[&[0u8;16][..],&100u32.to_be_bytes(),&[9;80]].concat();
    assert_eq!(&with_duration(&mvhd,42).unwrap()[16..20],&42u32.to_be_bytes());
}/// Output level for output sample durations, as `encode` chooses it.
#[cfg(test)]fn level_of(w:u32,h:u32,dur:&[u32],scale:u32)->u8{
    let avg=dur.len() as f64*f64::from(scale)/dur.iter().map(|&x|f64::from(x)).sum::<f64>();
    level_for_rate(w,h,peak_fps(dur,scale).max(avg))
}
#[test]fn level_follows_the_fastest_part_of_the_clip(){
    // 1 s at 240 fps then 2 s at 60 fps (timescale 2400): the average is 120 fps
    // (level 5.1 at 1080p); the 240 fps part needs 5.2.
    let mut d=vec![10u32;240];d.extend(vec![40u32;120]);
    assert_eq!(level_for_rate(1920,1080,120.0),51);assert_eq!(level_of(1920,1080,&d,2400),52);
    // Constant rates, exact and rounded to the tick: 240 fps at timescale 600 alternates 2 and 3 ticks.
    assert_eq!(level_of(1920,1080,&[20;299],600),40);
    assert_eq!(level_of(1920,1080,&[2,3].repeat(120),600),52);assert_eq!(level_of(1280,720,&[2,3].repeat(120),600),51);
    assert_eq!(level_of(1280,720,&[1;119],120),42);assert_eq!(level_of(3840,2160,&[20;59],600),51);
    // One timestamp rounded a tick early (iPhone 30 fps, timescale 600) is not a faster rate.
    let mut j=vec![20u32;299];j[100]=19;j[101]=21;assert_eq!(level_of(1920,1080,&j,600),40);
    // Also at either end; the last picture's own duration is the final neighbour.
    j[0]=21;j[1]=19;j[297]=19;j[298]=21;assert_eq!(level_of(1920,1080,&j,600),40);
    // An uncompensated short interval is a real one (30.8 fps exceeds level 4.0 at 1080p).
    j[298]=20;assert_eq!(level_of(1920,1080,&j,600),42);
    // A real burst shorter than any window: one or three 240 fps intervals in 30 fps video.
    let mut b=vec![80u32;90];b[45]=10;assert_eq!(level_of(1920,1080,&b,2400),52);
    b[44]=10;b[46]=10;assert_eq!(level_of(1920,1080,&b,2400),52);
    // One-tick 240 fps intervals at timescale 240 beside 30 fps (8 ticks): a real burst, 5.2, not 120 fps (5.1).
    let mut c=vec![8u32;60];c[30]=1;assert_eq!(level_of(1920,1080,&c,240),52);
    c[31]=1;c[32]=1;assert_eq!(level_of(1920,1080,&c,240),52);
    // Rounding at the edge of a 240 fps run at timescale 600 (2/3 alternating beside 20) still reads as 240 fps.
    let mut r=vec![20u32;30];r.extend([2,3].repeat(10));r.extend(vec![20u32;30]);assert_eq!(level_of(1920,1080,&r,600),52);
    assert!((peak_fps(&r,600)-240.0).abs()<1e-9);
    assert_eq!(peak_fps(&[],600),0.0);assert_eq!(peak_fps(&[5],600),0.0);
}
/// The level is chosen from presentation timing, which the output follows,
/// not from decode timing.
#[test]fn level_uses_presentation_timing(){
    // Decoded at 30 fps (80 ticks at 2400), presented at 240 fps (10 ticks) through
    // signed composition offsets: pts = 10·i.
    let n=16usize;let dur=vec![80u32;n];let pts:Vec<i64>=(0..n as i64).map(|i|10*i).collect();
    let t=Track{raw:&[],stbl:&[],entry:(&b"avc1"[..],&[][..]),video:true,kind:*b"vide",samples:vec![],desc:vec![],dur:dur.clone(),pts,scale:2400,grown:None};
    let (out,first)=presentation_durations(&t,80*n as u64).unwrap();assert_eq!(first,0);
    assert!(out[..n-1].iter().all(|&d|d==10));
    assert_eq!(level_for_rate(1920,1080,peak_fps(&dur,2400)),40);
    assert_eq!(level_for_rate(1920,1080,peak_fps(&out,2400)),52);
}
#[test]fn level_follows_macroblock_rate(){assert_eq!(level_for_rate(1920,1080,30.0),40);assert_eq!(level_for_rate(1920,1080,60.0),42);assert_eq!(level_for_rate(1920,1080,240.0),52);assert_eq!(level_for_rate(3840,2160,30.0),51);assert_eq!(level_for_rate(1280,720,30.0),31);}
#[test]fn annex_split(){assert_eq!(nal_units(b"\0\0\x01\x67\x22\0\0\0\x01\x68"),vec![&b"\x67\x22"[..],&b"\x68"[..]]);}}
