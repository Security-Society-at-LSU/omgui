pub fn v(s: &str) -> semver::Version {
    semver::Version::parse(s).unwrap()
}

pub fn archive(populate: impl FnOnce(&mut dyn FnMut(&str, &[u8], u32))) -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    populate(&mut |name, data, mode| {
        let mut header = tar::Header::new_gnu();
        header.set_mode(mode);
        header.set_size(data.len() as u64);
        tar.append_data(&mut header, name, data).unwrap();
    });
    tar.into_inner().unwrap().finish().unwrap()
}
