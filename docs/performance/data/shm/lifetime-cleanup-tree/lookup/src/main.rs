use smithay::wayland::compositor::{self as api, CompositorClientState, CompositorHandler, CompositorState, SubsurfaceCachedState, TraversalAction};
use std::{cell::Cell, hint::black_box, os::unix::net::UnixStream, sync::Arc, time::{Duration,Instant}};
use wayland_client::{protocol::{wl_callback as callback,wl_compositor as compositor,wl_registry as registry,wl_subcompositor as subcompositor,wl_subsurface as subsurface,wl_surface as surface},Connection,Dispatch as ClientDispatch,EventQueue,QueueHandle};
use wayland_server::{backend::ClientData,Client,Display,protocol::wl_surface::WlSurface};
#[derive(Default)] struct ClientState(CompositorClientState);
impl ClientData for ClientState {}
struct State { compositor:CompositorState,surfaces:Vec<WlSurface> }
impl CompositorHandler for State {
 fn compositor_state(&mut self)->&mut CompositorState { &mut self.compositor }
 fn client_compositor_state<'a>(&self,client:&'a Client)->&'a CompositorClientState { &client.get_data::<ClientState>().unwrap().0 }
 fn new_surface(&mut self,s:&WlSurface){self.surfaces.push(s.clone());}
 fn commit(&mut self,_:&WlSurface){}
}
smithay::delegate_compositor!(State);
#[derive(Default)] struct Events{globals:Vec<(u32,String)>,synced:bool}
impl ClientDispatch<registry::WlRegistry,()> for Events {fn event(s:&mut Self,_:&registry::WlRegistry,e:registry::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){if let registry::Event::Global{name,interface,..}=e{s.globals.push((name,interface));}}}
impl ClientDispatch<callback::WlCallback,()> for Events {fn event(s:&mut Self,_:&callback::WlCallback,_:callback::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){s.synced=true;}}
wayland_client::delegate_noop!(Events: ignore compositor::WlCompositor);
wayland_client::delegate_noop!(Events: ignore subcompositor::WlSubcompositor);
wayland_client::delegate_noop!(Events: ignore surface::WlSurface);
wayland_client::delegate_noop!(Events: ignore subsurface::WlSubsurface);
#[repr(C)] struct PollFd { fd:i32, events:i16, revents:i16 }
unsafe extern "C" {fn poll(fds:*mut PollFd,count:usize,timeout:i32)->i32;}
fn dispatch(d:&mut Display<State>,s:&mut State,c:&Connection,q:&mut EventQueue<Events>,e:&mut Events){
 use std::os::fd::AsRawFd;
 e.synced=false;c.display().sync(&q.handle(),());c.flush().unwrap();
 let started=Instant::now();
 while !e.synced {
  d.dispatch_clients(s).unwrap();d.flush_clients().unwrap();q.dispatch_pending(e).unwrap();
  let mut fd=PollFd{fd:c.backend().poll_fd().as_raw_fd(),events:1,revents:0};
  if unsafe{poll(&mut fd,1,0)}>0{q.blocking_dispatch(e).unwrap();}
  assert!(started.elapsed()<Duration::from_secs(10),"protocol setup timed out");
 }
}
fn bench(root:&WlSurface,n:usize,mode:&str)->(u64,usize,usize){
 let visited=Cell::new(0usize);let checksum=Cell::new(0usize);
 let state=mode.contains("state");let limit=if mode.starts_with("top"){1}else if mode.starts_with("half"){n/2+1}else{usize::MAX};
 let walk=||{visited.set(0);api::with_surface_tree_downward(black_box(root),(),|_,states,_|{
   if mode=="prune"{return TraversalAction::SkipChildren;}
   if state{let p=states.cached_state.get::<SubsurfaceCachedState>().current().location;checksum.set(checksum.get().wrapping_add(black_box(p.x as usize)));}
   TraversalAction::DoChildren(())
  },|_,_,_|visited.set(visited.get()+1),|_,_,_|visited.get()<limit);black_box(visited.get());};
 for _ in 0..100{walk();}
 let warm=Instant::now();for _ in 0..std::env::var("TREE_WARMUPS").ok().and_then(|s|s.parse().ok()).unwrap_or(1000){walk();}let warm_ns=warm.elapsed().as_nanos() as u64;
 let warmups=std::env::var("TREE_WARMUPS").ok().and_then(|s|s.parse().ok()).unwrap_or(1000u64);
 let budget=std::env::var("TREE_BUDGET_NS").ok().and_then(|s|s.parse().ok()).unwrap_or(150_000_000u64);
 let minimum=std::env::var("TREE_MIN_ITERS").ok().and_then(|s|s.parse().ok()).unwrap_or(2000u64);
 let iters=(budget/(warm_ns/warmups).max(1)).clamp(minimum,2_000_000) as usize;
 let start=Instant::now();for _ in 0..iters{walk();}let ns=start.elapsed().as_nanos() as u64;
 (ns,iters,visited.get()+black_box(checksum.get())*0)
}
fn main(){
 let sizes:Vec<usize>=std::env::args().skip(1).map(|s|s.parse().unwrap()).collect();
 println!("size,mode,sample,total_ns,iterations,visited,ns_per_walk");
 for n in sizes{
  let mut display=Display::new().unwrap();let mut dh=display.handle();let mut s=State{compositor:CompositorState::new_v6::<State>(&dh),surfaces:Vec::new()};
  let (server,socket)=UnixStream::pair().unwrap();socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();dh.insert_client(server,Arc::new(ClientState::default())).unwrap();let c=Connection::from_socket(socket).unwrap();let mut q=c.new_event_queue();let r=c.display().get_registry(&q.handle(),());let mut e=Events::default();dispatch(&mut display,&mut s,&c,&mut q,&mut e);
  let global=|i:&str|e.globals.iter().find(|(_,name)|name==i).unwrap().0;
  let comp:compositor::WlCompositor=r.bind(global("wl_compositor"),6,&q.handle(),());let sub:subcompositor::WlSubcompositor=r.bind(global("wl_subcompositor"),1,&q.handle(),());
  let parent=comp.create_surface(&q.handle(),());let mut clients=Vec::new();for _ in 0..n{clients.push(comp.create_surface(&q.handle(),()));}let roles:Vec<_>=clients.iter().map(|child|sub.get_subsurface(child,&parent,&q.handle(),())).collect();parent.commit();dispatch(&mut display,&mut s,&c,&mut q,&mut e);let root=&s.surfaces[0];assert_eq!(s.surfaces.len(),n+1);
  for sample in 0..std::env::var("TREE_SAMPLES").ok().and_then(|s|s.parse().ok()).unwrap_or(7){for mode in ["full_light","full_state","top_state","half_state","prune"]{let(ns,iterations,visited)=bench(root,n,mode);let expected=match mode{"top_state"|"prune"=>1,"half_state"=>n/2+1,_=>n+1};assert_eq!(visited,expected);println!("{n},{mode},{sample},{ns},{iterations},{visited},{:.3}",ns as f64/iterations as f64);}}
  black_box(roles);
 }
}
