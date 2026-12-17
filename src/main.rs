#![feature(slice_from_ptr_range)]
use std::{collections::HashSet, os::fd::OwnedFd, path::{Path, PathBuf}, sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}}};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher, event::{AccessKind, AccessMode}};
use ui::{Result, Widget, EventContext, Event::{self, Key, Trigger}, new_trigger, run_with_trigger, trigger, size, int2, vulkan, shader};
use vulkan::{default, Context, Commands, Image as GPUImage, image, PrimitiveTopology, ImageView, WriteDescriptorSet, DescriptorImageInfo, linear};
use image::{Image, rgb, rgba, load_rgba8, load_exr, sRGB8_OETF12, oetf8_12, oetf8_12_rgb, sRGB8_EOTF, eotf8_rgb};
shader!{view}

fn watch_target(path: &Path) -> (PathBuf, PathBuf) {
	let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
	let parent = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
	let full = match path.file_name() {
		Some(name) => parent.join(name),
		None => std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()),
	};
	(parent, full)
}

fn load_gpu_image(context: &Context, commands: &mut Commands, path: &Path) -> Result<Arc<GPUImage>> {
	let image = if let Ok(image) = load_exr(path) {
	    let [Some(&min), Some(&max)] = [image.data.iter().min_by(|a,b| f32::total_cmp(a,b)), image.data.iter().max_by(|a,b| f32::total_cmp(a,b))] else {unreachable!()};
	    let oetf = &sRGB8_OETF12;
	    Image::from_iter(image.size, image.data.iter().map(|&z| { let v = oetf8_12(oetf, ((z-min)/(max-min)).clamp(0., 1.)); rgba{r: v, g: v, b: v, a: 0xFF}}))
    } else { 
		let oetf = &sRGB8_OETF12;
		let eotf = &sRGB8_EOTF;
		load_rgba8(path).map(|rgba{r,g,b,a}| {
			let rgb{r,g,b} = oetf8_12_rgb(oetf, (a as f32 / 255.) * eotf8_rgb(eotf, rgb{r,g,b}));
			rgba{r,g,b,a}
		}) 
	};
	self::image(context, commands, image.as_ref())
}

struct App {
	pass: view::Pass,
	images: Box<[PathBuf]>,
	image: Arc<GPUImage>,
	index: usize,
	pending: Arc<Mutex<Vec<PathBuf>>>,
	triggered: Arc<AtomicBool>,
	_watcher: RecommendedWatcher,
}
impl App {
	fn new(context: &Context, commands: &mut Commands, trigger_fd: Arc<OwnedFd>) -> Result<Self> {
		let mut args = std::env::args().skip(1).peekable();
		let args: Box<[_]> = if args.peek().is_none() { Box::new([".".into()]) } else { args.collect() };
		let mut images = Vec::new();
		for path in args {
			if std::fs::metadata(&path)?.is_dir() {
				for entry in std::fs::read_dir(path)? { images.push(entry?.path()); }
			} else {
				images.push(path.into());
			}
		}
		let images = images.into_boxed_slice();
		let image = load_gpu_image(context, commands, &images[0])?;

		let pending = Arc::new(Mutex::new(Vec::new()));
		let triggered = Arc::new(AtomicBool::new(false));
		let mut watcher = {
			let pending = pending.clone();
			let triggered = triggered.clone();
			notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
				let Ok(event) = res else { return };
				if matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_) | EventKind::Access(AccessKind::Close(AccessMode::Write))) {
					pending.lock().unwrap().extend(event.paths);
					if !triggered.swap(true, Ordering::AcqRel) {
						let _ = trigger(&*trigger_fd);
					}
				}
			})?
		};
		let mut watched = HashSet::new();
		for path in &images {
			let (parent, _) = watch_target(path);
			if watched.insert(parent.clone()) {
				watcher.watch(&parent, RecursiveMode::NonRecursive)?;
			}
		}

		Ok(Self{pass: view::Pass::new(context, false, PrimitiveTopology::TriangleList, true)?, images, image, index: 0, pending, triggered, _watcher: watcher})
	}
}

impl Widget for App {
fn paint(&mut self, context: &Context, commands: &mut Commands, target: Arc<ImageView>, _: size, _: int2) -> Result<()> {
	let Self{pass, image, ..} = self;
	let [target_w, target_h, _] = target.image().extent().map(|x| x as f32);
	let [image_w, image_h, _] = image.extent().map(|x| x as f32);
	let s = (target_w / image_w).min(target_h / image_h);
	let scale = [image_w * s / target_w, image_h * s / target_h];
	pass.begin_rendering(context, commands, target.clone(), None, true, &view::Uniforms{scale}, &[
		WriteDescriptorSet::image(1, &DescriptorImageInfo{image_view: Some(&ImageView::new_default(&image)?), ..default()}),
		WriteDescriptorSet::image(2, &DescriptorImageInfo{sampler: Some(&linear(context)), ..default()}),
	])?;
	unsafe{commands.draw(3, 1, 0, 0)}?;
	commands.end_rendering()?;
	Ok(())
}
fn event(&mut self, context: &Context, commands: &mut Commands, _size: size, _: &mut EventContext, event: &Event) -> Result<bool> {
	match event {
		Key('←') => {
			self.index = (self.index+self.images.len()-1)%self.images.len();
			self.image = load_gpu_image(context, commands, &self.images[self.index])?;
			Ok(true)
		}
		Key('→') => {
			self.index = (self.index+1)%self.images.len();
			self.image = load_gpu_image(context, commands, &self.images[self.index])?;
			Ok(true)
		}
		Trigger => {
			self.triggered.store(false, Ordering::Release);
			let paths = std::mem::take(&mut *self.pending.lock().unwrap());
			let (_, current) = watch_target(&self.images[self.index]);
			if !paths.iter().any(|p| p == &current) { return Ok(false); }
			match load_gpu_image(context, commands, &self.images[self.index]) {
				Ok(image) => { self.image = image; Ok(true) }
				Err(e) => { eprintln!("reload {}: {e}", self.images[self.index].display()); Ok(false) }
			}
		}
		_ => Ok(false),
	}
}
}

fn main() -> Result {
	let trigger_fd = Arc::new(new_trigger()?);
	let t = trigger_fd.clone();
	run_with_trigger(&*trigger_fd, "view", Box::new(move |context, commands| Ok(Box::new(App::new(context, commands, t)?))))
}
