use f3rt_frontend::capture_io::WavWriter;
use f3rt_machine::Machine;

pub(super) enum Output {
    Discard,
    Wav(WavWriter),
    Pcm(Vec<u8>),
}

pub(super) struct AudioCapture {
    pub frames: u64,
    pub nonzero: u64,
    pub peak: i32,
    pub output: Output,
    buffer: [i16; 8192],
}

impl AudioCapture {
    pub fn new(output: Output) -> Self {
        Self {
            output,
            frames: 0,
            nonzero: 0,
            peak: 0,
            buffer: [0; 8192],
        }
    }

    pub fn drain(&mut self, machine: &mut Machine) -> Result<(), String> {
        const MAX_PCM_BYTES: usize = 6 << 20;
        let capacity = self.buffer.len() / 2;
        loop {
            let frames = machine.audio_render(&mut self.buffer, capacity);
            if frames == 0 {
                return Ok(());
            }
            self.frames += frames as u64;
            let samples = &self.buffer[..frames * 2];
            for &sample in samples {
                self.peak = self.peak.max(i32::from(sample).abs());
                self.nonzero += u64::from(sample != 0);
            }
            match &mut self.output {
                Output::Discard => {}
                Output::Wav(writer) => writer.append(samples)?,
                Output::Pcm(bytes) => {
                    if bytes.len() + std::mem::size_of_val(samples) > MAX_PCM_BYTES {
                        return Err("captured audio exceeds 6 MiB; use audio:\"wav\" with wav_path for long runs".into());
                    }
                    bytes.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
                }
            }
        }
    }
}
