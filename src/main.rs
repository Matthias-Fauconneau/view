#![feature(slice_from_ptr_range)]
use ui::{Result, run, Widget, EventContext, Event::{self, Key}, size, int2, vulkan, shader};
use vulkan::{default, Context, Commands, Arc, Image as GPUImage, image, PrimitiveTopology, ImageView, WriteDescriptorSet, DescriptorImageInfo, linear};
use image::{load_rgb8, rgba8};
shader!{view}

struct App {
	pass: view::Pass,
	images: Box<[std::path::PathBuf]>,
	image: Arc<GPUImage>,
	index: usize,
}
impl App {
	fn new(context: &Context, commands: &mut Commands) -> Result<Self> {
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
		let image = image(context, commands, load_rgb8(&images[0]).map(|v| rgba8::from(v)).as_ref())?;
		Ok(Self{pass: view::Pass::new(context, false, PrimitiveTopology::TriangleList, false)?, images, image, index: 0})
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
	let need_paint = match event {
		Key('←') => { self.index = (self.index+self.images.len()-1)%self.images.len(); true },
		Key('→') => { self.index = (self.index+1)%self.images.len(); true },
		_ => false,
	};
	if need_paint { self.image = image(context, commands, load_rgb8(&self.images[self.index]).map(|v| rgba8::from(v)).as_ref())?; }
	Ok(need_paint)
}
}

fn main() -> Result { run("view", Box::new(|context, commands| Ok(Box::new(App::new(context, commands)?)))) }
