import {useEffect,useRef,useState} from 'react';
import {command,type FileAsset} from '../lib/desktop';
type VoiceStatus={asset:FileAsset|null;failure_code:string|null;failure_message:string|null;stage?:string|null;xml_attributes:string[]};
const stageLabels:Record<string,string>={locate:'定位消息',check_login:'检查登录',discover_media:'发现媒体库',read_media:'读取媒体库',validate:'校验语音',save:'保存',done:'已完成'};
function failureText(a:VoiceStatus):string{
  if(!a.failure_message)return '';
  const stage=a.stage?stageLabels[a.stage]??a.stage:'';
  return `${a.failure_message}（${a.failure_code??''}${stage?` · 阶段：${stage}`:''}）`;
}
import {Transcription} from './Transcription';

export function ReceivedVoice({accountId,position}:{accountId:string;position:number}) {
  const [saved,setSaved]=useState(false),[loaded,setLoaded]=useState(false),[busy,setBusy]=useState(false),[checking,setChecking]=useState(false),[error,setError]=useState(''),[url,setUrl]=useState(''),[failure,setFailure]=useState('');
  const generation=useRef(0),objectUrl=useRef(''),audio=useRef<HTMLAudioElement>(null);
  function applyStatus(a:VoiceStatus){setSaved(Boolean(a.asset));setFailure(a.asset?'':failureText(a));setLoaded(true);}
  useEffect(()=>{const token=++generation.current;setSaved(false);setLoaded(false);setBusy(false);setChecking(false);setError('');setFailure('');setUrl('');void command<VoiceStatus>('native_received_voice_asset',{accountId,position}).then(a=>{if(token===generation.current)applyStatus(a);},e=>{if(token===generation.current){setError(e instanceof Error?e.message:String(e));setLoaded(true);}});return()=>{generation.current++;if(objectUrl.current)URL.revokeObjectURL(objectUrl.current);objectUrl.current='';};},[accountId,position]);
  async function retry() {
    const token=++generation.current;
    setBusy(true);setChecking(true);setError('');setFailure('');
    try{const a=await command<VoiceStatus>('native_received_voice_asset',{accountId,position});if(token===generation.current)applyStatus(a);}
    catch(e){if(token===generation.current)setError(e instanceof Error?e.message:String(e));}
    finally{if(token===generation.current){setBusy(false);setChecking(false);}}
  }
  async function prepare() {
    const token=generation.current;
    setBusy(true);setError('');
    try {
      const values=await command<number[]>('native_received_voice_preview',{accountId,position});
      const bytes=new Uint8Array(values);values.fill(0);
      try {
        if(token!==generation.current)return;
        if(bytes.length<44||bytes.length>1920044)throw new Error('语音内容大小无效');
        const next=URL.createObjectURL(new Blob([bytes],{type:'audio/wav'}));
        if(objectUrl.current)URL.revokeObjectURL(objectUrl.current);objectUrl.current=next;setUrl(next);
      }finally{bytes.fill(0);}
    }catch(e){if(token===generation.current)setError(e instanceof Error?e.message:String(e));}
    finally{if(token===generation.current)setBusy(false);}
  }
  function close(){audio.current?.pause();if(objectUrl.current)URL.revokeObjectURL(objectUrl.current);objectUrl.current='';setUrl('');}
  return <div className="received-voice">
    {url?<><audio ref={audio} controls preload="metadata" src={url} aria-label="收到的语音" style={{display:'block',maxWidth:'100%'}}/><button className="button" onClick={close}>收起语音</button></>:<button className="button" disabled={!saved||busy} onClick={()=>void prepare()}>{busy&&!checking?'正在读取语音…':'准备预听'}</button>}
    {checking&&<span className="field" role="status">重新检查登录与媒体库并定位语音…</span>}
    {loaded&&!saved&&!checking&&<>{(failure||!error)&&<span className="field">{failure||'尚未保存音频：在微信里播放这条语音后点重试'}</span>}<button className="button" disabled={busy} onClick={()=>void retry()}>重试读取</button></>}
    {saved&&<span className="field">本机加密缓存 / 24小时 · 点击播放器播放</span>}
    {saved&&<Transcription accountId={accountId} source={{kind:'received',position}} disabled={busy}/>}
    {error&&<p className="error-notice" role="alert">{error}</p>}
  </div>;
}
