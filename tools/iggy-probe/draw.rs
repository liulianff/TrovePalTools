// CPU GDraw adapter. Iggy accesses buffers synchronously on the player thread.
use std::{cell::RefCell, collections::HashMap};
#[derive(Default)]
struct Canvas {
    w: usize,
    h: usize,
    mask: Vec<u8>,
    pixels: Vec<[u8; 3]>,
    meshes: HashMap<usize, (Vec<u32>, Vec<u16>)>,
    textures: HashMap<usize, (usize, usize, Vec<u32>)>,
    created: usize,
    released: usize,
    points: Vec<Vertex>,
    quads: Vec<u16>,
    batches: usize,
    triangles: usize,
    skipped: usize,
}
thread_local! {static SCREEN:RefCell<Canvas>=RefCell::new(Canvas::default());}
unsafe extern "C" fn start(p: *mut u32) {
    *p = 8;
    *p.add(1) = 255;
}
unsafe extern "C" fn begin(w: u32, h: u32, _: f32, _: f32) {
    SCREEN.with_borrow_mut(|s| {
        s.w = w as usize;
        s.h = h as usize;
        s.mask.resize(s.w * s.h, 0);
        s.mask.fill(0);
        s.pixels.resize(s.w * s.h, [0; 3]);
        s.pixels.fill([24, 31, 42]);
    });
}
unsafe extern "C" fn alloc(_: usize, _: usize, v: u32, i: u32, a: *mut usize, _: usize) -> i32 {
    let v_len = (v as usize).div_ceil(4);
    let i_len = (i as usize).div_ceil(2);
    // Reserve at least one element so zero-sized allocations still get distinct heap addresses as handle IDs.
    let mut vertices = Vec::with_capacity(v_len.max(1));
    vertices.resize(v_len, 0u32);
    let mut indices = Vec::with_capacity(i_len.max(1));
    indices.resize(i_len, 0u16);
    *a = vertices.as_mut_ptr() as usize;
    *a.add(1) = indices.as_mut_ptr() as usize;
    *a.add(14) = 0;
    SCREEN.with_borrow_mut(|s| {
        s.created += 1;
        assert!(
            s.meshes.insert(*a, (vertices, indices)).is_none(),
            "duplicate mesh handle"
        );
    });
    1
}
unsafe extern "C" fn commit(a: *mut usize, _: usize) -> usize {
    #[cfg(feature="embedded")]
    if desktop(){
        SCREEN.with_borrow_mut(|s|{
            if let Some((w,h,pixels))=s.textures.get_mut(&*a){
                embedded::texture(*w,*h,pixels);
            }
        });
    }
    *a
}
unsafe extern "C" fn tex(
    _: usize,
    w: u32,
    h: u32,
    _: u32,
    _: usize,
    a: *mut usize,
    _: usize,
) -> i32 {
    let len = (w as usize)
        .checked_mul(h as usize)
        .expect("texture size overflow");
    // Reserve at least one element so 0x0 textures still get distinct heap addresses as handle IDs.
    let mut data = Vec::with_capacity(len.max(1));
    data.resize(len, 0u32);
    *a = data.as_mut_ptr() as usize;
    *a.add(1) = h as usize | ((w as usize * 4) << 32);
    *a.add(2) = 0;
    *a.add(14) = 0;
    SCREEN.with_borrow_mut(|s| {
        s.created += 1;
        assert!(
            s.textures.insert(*a, (w as usize, h as usize, data)).is_none(),
            "duplicate texture handle"
        );
    });
    1
}
unsafe extern "C" fn patch(
    id: usize,
    _: usize,
    x: u32,
    y: u32,
    stride: u32,
    w: u32,
    h: u32,
    data: *const u8,
) {
    SCREEN.with_borrow_mut(|s| {
        if let Some((width, height, pixels)) = s.textures.get_mut(&id) {
            if x + w > *width as u32 || y + h > *height as u32 || data.is_null() {
                return;
            }
            for j in 0..h {
                for i in 0..w {
                    let alpha = *data.add((j * stride + i) as usize);
                    pixels[(j + y) as usize * *width + (i + x) as usize] =
                        alpha as u32 * 0x01010101;
                }
            }
        }
    });
}
#[derive(Default, Copy, Clone)]
struct Vertex {
    x: f32,
    y: f32,
    u: f32,
    v: f32,
}
fn edge(a: Vertex, b: Vertex, x: f32, y: f32) -> f32 {
    (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x)
}
unsafe extern "C" fn draw(a: *const u32, b: *const u32, id: usize, _: usize) {
    SCREEN.with_borrow_mut(|s| {
        s.batches += 1;
        let mode = *a.add(1);
        let read = *a.add(4) as u8;
        let write = (*a.add(4) >> 8) as u8;
        let fmt = *b.add(6);
        let count = *b.add(4) as usize;
        let ni = *b.add(5) as usize;
        let texture = s.textures.get(&a.add(8).cast::<usize>().read_unaligned());
        let stride = if fmt == 0 { 2 } else { 4 };
        let fields = a.cast::<f32>();
        let mat = a.add(16).cast::<*const f32>().read_unaligned();
        let m = std::slice::from_raw_parts(mat, 6);
        let (vertices, indices): (&[u32], &[u16]);
        let quads = &mut s.quads;
        quads.clear();
        if let Some((v, i)) = s.meshes.get(&id) {
            let vo = *b as usize / 4;
            let io = *b.add(2) as usize / 2;
            if vo + stride * count > v.len() || io + ni > i.len() {
                s.skipped += 1;
                return;
            }
            vertices = &v[vo..vo + stride * count];
            indices = &i[io..io + ni];
        } else if id == 0 && count > 0 && count < 65536 {
            vertices =
                std::slice::from_raw_parts(b.cast::<*const u32>().read_unaligned(), stride * count);
            if ni == 0 {
                for j in (0..count as u16).step_by(4) {
                    quads.extend([j, j + 1, j + 2, j, j + 2, j + 3]);
                }
                indices = quads;
            } else {
                indices =
                    std::slice::from_raw_parts(b.add(2).cast::<*const u16>().read_unaligned(), ni);
            }
        } else {
            s.skipped += 1;
            return;
        }
        let mut color = [0.; 4];
        for k in 0..4 {
            color[k] = *fields.add(18 + k);
        }
        let points = &mut s.points;
        points.clear();
        for v in vertices.chunks_exact(stride) {
            let x = f32::from_bits(v[0]);
            let y = f32::from_bits(v[1]);
            let (px, py) = if mode == 4 {
                (x, y)
            } else {
                (x * m[0] + y * m[2] + m[4], x * m[1] + y * m[3] + m[5])
            };
            let (u, v) = if fmt == 2 {
                (f32::from_bits(v[2]), f32::from_bits(v[3]))
            } else if texture.is_some() {
                (
                    x * *fields.add(26) + y * *fields.add(27) + *fields.add(29),
                    x * *fields.add(30) + y * *fields.add(31) + *fields.add(33),
                )
            } else {
                (0., 0.)
            };
            points.push(Vertex { x: px, y: py, u, v });
        }
        for tri in indices.chunks_exact(3) {
            if tri.iter().any(|&k| k as usize >= points.len()) {
                continue;
            }
            let [p, q, r] = [tri[0], tri[1], tri[2]].map(|i| points[i as usize]);
            let area = edge(p, q, r.x, r.y);
            if area.abs() < 0.00001 {
                continue;
            }
            s.triangles += 1;
            for j in
                (p.y.min(q.y).min(r.y) as usize)..(p.y.max(q.y).max(r.y).ceil() as usize).min(s.h)
            {
                for i in (p.x.min(q.x).min(r.x) as usize)
                    ..(p.x.max(q.x).max(r.x).ceil() as usize).min(s.w)
                {
                    let x = i as f32 + 0.5;
                    let y = j as f32 + 0.5;
                    let f = edge(q, r, x, y) / area;
                    let g = edge(r, p, x, y) / area;
                    let h = 1. - f - g;
                    if f < 0. || g < 0. || h < 0. {
                        continue;
                    }
                    let stencil = &mut s.mask[j * s.w + i];
                    if *stencil & read != read {
                        continue;
                    }
                    if mode == 0 {
                        *stencil |= write;
                        continue;
                    }
                    let mut c = color;
                    if let Some((w, hgt, pix)) = texture {
                        if *w > 0 && *hgt > 0 {
                            let u = ((f * p.u + g * q.u + h * r.u) * *w as f32) as usize;
                            let v = ((f * p.v + g * q.v + h * r.v) * *hgt as f32) as usize;
                            let rgba = pix[v.min(hgt - 1) * w + u.min(w - 1)].to_le_bytes();
                            for k in 0..4 {
                                c[k] *= rgba[k] as f32 / 255.;
                            }
                        }
                    }
                    let target = &mut s.pixels[j * s.w + i];
                    for k in 0..3 {
                        target[k] = (c[k] * 255. + target[k] as f32 * (1. - c[3])) as u8;
                    }
                }
            }
        }
    });
}
#[cfg(not(feature = "live"))]
fn save(name: &str) {
    SCREEN.with_borrow(|s| {
        let mut bytes = format!("P6\n{} {}\n255\n", s.w, s.h).into_bytes();
        bytes.extend_from_slice(s.pixels.as_flattened());
        let changed = s.pixels.iter().filter(|p| **p != [24, 31, 42]).count();
        eprintln!(
            "{}x{} batches={} triangles={} skipped={} pixels={changed}",
            s.w, s.h, s.batches, s.triangles, s.skipped
        );
        std::fs::write(format!("{name}.ppm"), bytes).unwrap();
        assert!(changed > 1000 && s.skipped == 0 && s.triangles > 0);
    })
}
impl Canvas {
    fn bytes(&self) -> usize {
        self.meshes
            .values()
            .map(|(a, b)| 4 * a.len() + 2 * b.len())
            .sum::<usize>()
            + self
                .textures
                .values()
                .map(|(_, _, a)| 4 * a.len())
                .sum::<usize>()
    }
    fn report(&self) {
        eprintln!(
            "resources created={} released={} meshes={} textures={} bytes={}",
            self.created,
            self.released,
            self.meshes.len(),
            self.textures.len(),
            self.bytes()
        );
    }
}
// GDraw slots 15/16 query residency, 18/19 release a texture/mesh.
// The ID is the backing allocation address. Never dereference a retired ID.
unsafe extern "C" fn has_texture(id: usize, _: P, _: P) -> i32 {
    SCREEN.with_borrow(|s| i32::from(s.textures.contains_key(&id)))
}
unsafe extern "C" fn has_mesh(id: usize, _: P, _: P) -> i32 {
    SCREEN.with_borrow(|s| i32::from(s.meshes.contains_key(&id)))
}
unsafe extern "C" fn free_texture(id: usize, _: P, _: P) {
    SCREEN.with_borrow_mut(|s| {
        if s.textures.remove(&id).is_some() {
            s.released += 1;
        }
    })
}
unsafe extern "C" fn free_mesh(id: usize, _: P, _: P) {
    SCREEN.with_borrow_mut(|s| {
        if s.meshes.remove(&id).is_some() {
            s.released += 1;
        }
    })
}

#[cfg(test)]
mod draw_tests {
    use super::*;

    #[test]
    fn released_handles_are_no_longer_resident() {
        SCREEN.replace(Canvas::default());
        let mut buf = [0usize; 16];
        unsafe {
            assert_eq!(alloc(0, 5, 64, 12, buf.as_mut_ptr(), 0), 1);
            let mesh = commit(buf.as_mut_ptr(), 0);
            assert_eq!(tex(0, 8, 4, 0, 0, buf.as_mut_ptr(), 0), 1);
            let texture = commit(buf.as_mut_ptr(), 0);
            assert_eq!(has_mesh(mesh, null_mut(), null_mut()), 1);
            assert_eq!(has_texture(texture, null_mut(), null_mut()), 1);
            SCREEN.with_borrow(|s| assert_eq!(s.bytes(), 64 + 12 + 8 * 4 * 4));
            free_mesh(mesh, null_mut(), null_mut());
            free_mesh(mesh, null_mut(), null_mut());
            assert_eq!(has_mesh(mesh, null_mut(), null_mut()), 0);
            assert_eq!(has_texture(texture, null_mut(), null_mut()), 1);
            free_texture(texture, null_mut(), null_mut());
            assert_eq!(has_texture(texture, null_mut(), null_mut()), 0);
        }
        SCREEN.with_borrow(|s| assert_eq!((s.created, s.released, s.bytes()), (2, 2, 0)));
    }

    #[test]
    fn frame_reset_clears_pixels_and_masks_without_reallocating() {
        SCREEN.replace(Canvas::default());
        unsafe {
            begin(32, 16, 1., 1.);
        }
        let storage = SCREEN.with_borrow_mut(|s| {
            s.mask[1] = 255;
            s.pixels[0] = [0; 3];
            (s.mask.as_ptr(), s.pixels.as_ptr())
        });
        unsafe {
            begin(32, 16, 1., 1.);
        }
        SCREEN.with_borrow(|s| {
            assert_eq!(storage, (s.mask.as_ptr(), s.pixels.as_ptr()));
            assert!(s.mask.iter().all(|&m| m == 0));
            assert!(s.pixels.iter().all(|&p| p == [24, 31, 42]));
        });
    }

    #[test]
    fn zero_sized_allocations_have_distinct_handles() {
        SCREEN.replace(Canvas::default());
        let mut buf = [0usize; 16];
        unsafe {
            assert_eq!(alloc(0, 5, 0, 0, buf.as_mut_ptr(), 0), 1);
            let m1 = commit(buf.as_mut_ptr(), 0);
            assert_eq!(alloc(0, 5, 0, 0, buf.as_mut_ptr(), 0), 1);
            let m2 = commit(buf.as_mut_ptr(), 0);
            assert_eq!(tex(0, 0, 0, 0, 0, buf.as_mut_ptr(), 0), 1);
            let t1 = commit(buf.as_mut_ptr(), 0);
            assert_eq!(tex(0, 0, 0, 0, 0, buf.as_mut_ptr(), 0), 1);
            let t2 = commit(buf.as_mut_ptr(), 0);
            let mut ids = [m1, m2, t1, t2];
            ids.sort_unstable();
            assert!(ids.windows(2).all(|w| w[0] != w[1]));
            assert_eq!(has_mesh(m1, null_mut(), null_mut()), 1);
            assert_eq!(has_mesh(m2, null_mut(), null_mut()), 1);
            assert_eq!(has_texture(t1, null_mut(), null_mut()), 1);
            assert_eq!(has_texture(t2, null_mut(), null_mut()), 1);
            SCREEN.with_borrow(|s| assert_eq!(s.bytes(), 0));
            free_mesh(m1, null_mut(), null_mut());
            free_mesh(m2, null_mut(), null_mut());
            free_texture(t1, null_mut(), null_mut());
            free_texture(t2, null_mut(), null_mut());
            assert_eq!(has_mesh(m1, null_mut(), null_mut()), 0);
            assert_eq!(has_mesh(m2, null_mut(), null_mut()), 0);
            assert_eq!(has_texture(t1, null_mut(), null_mut()), 0);
            assert_eq!(has_texture(t2, null_mut(), null_mut()), 0);
        }
        SCREEN.with_borrow(|s| {
            assert_eq!((s.created, s.released, s.bytes()), (4, 4, 0));
            assert!(s.meshes.is_empty() && s.textures.is_empty());
        });
    }
}
