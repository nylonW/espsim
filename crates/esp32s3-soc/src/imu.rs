//! Interactive 3D physics model for the QMI8658 6-axis IMU (Accelerometer + Gyroscope).
//!
//! Tracks 3D watch orientation (`pitch`, `roll`, `yaw`), real-time angular velocity (`gx`, `gy`, `gz`),
//! gravity projection into the watch's body frame, and dynamic impulses (shake, wrist-raise, spin).

use serde::{Deserialize, Serialize};
use waveshare_175c_hal::types::ImuSample;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Imu3dRig {
    /// Pitch angle in degrees (tilt forward/backward around X axis, -180..180).
    pub pitch_deg: f32,
    /// Roll angle in degrees (tilt left/right around Y axis, -180..180).
    pub roll_deg: f32,
    /// Yaw angle in degrees (compass rotation around Z axis, -180..180).
    pub yaw_deg: f32,

    /// Current angular velocity in degrees per second (QMI8658 gyro output).
    pub gx_dps: f32,
    pub gy_dps: f32,
    pub gz_dps: f32,

    /// Transient linear acceleration from shake/flick impulses (in g).
    pub linear_ax: f32,
    pub linear_ay: f32,
    pub linear_az: f32,

    /// Continuous auto-spin mode (great for testing IMU-driven 60fps 3D UI).
    pub auto_spin: bool,
    /// Active wrist-raise animation timer (seconds remaining).
    pub wrist_raise_timer: f32,
    /// Active shake animation timer (seconds remaining).
    pub shake_timer: f32,
    /// Sensor temperature (°C).
    pub temp_c: f32,

    /// Optional live hardware IMU override (e.g. real Android Accelerometer + Gyroscope).
    /// When `Some`, `sample()` uses this live sensor reading directly while still allowing
    /// transient shake impulses on top.
    #[serde(skip)]
    pub external_sample: Option<ImuSample>,
}

impl Default for Imu3dRig {
    fn default() -> Self {
        Self {
            pitch_deg: 0.0,
            roll_deg: 0.0,
            yaw_deg: 0.0,
            gx_dps: 0.0,
            gy_dps: 0.0,
            gz_dps: 0.0,
            linear_ax: 0.0,
            linear_ay: 0.0,
            linear_az: 0.0,
            auto_spin: false,
            wrist_raise_timer: 0.0,
            shake_timer: 0.0,
            temp_c: 31.4,
            external_sample: None,
        }
    }
}

impl Imu3dRig {
    /// Apply a 3D viewport mouse drag (`dx`, `dy` in screen pixels) over `dt_s` seconds.
    /// Updates both orientation angles AND realistic instantaneous gyroscope angular velocities!
    pub fn apply_3d_drag(&mut self, dx: f32, dy: f32, yaw_delta: f32, dt_s: f32) {
        let dt = dt_s.max(0.004);
        let sensitivity = 0.65; // deg per pixel
        let d_roll = dx * sensitivity;
        let d_pitch = dy * sensitivity;
        let d_yaw = yaw_delta * sensitivity;

        self.roll_deg = wrap_deg(self.roll_deg + d_roll);
        self.pitch_deg = wrap_deg(self.pitch_deg + d_pitch);
        self.yaw_deg = wrap_deg(self.yaw_deg + d_yaw);

        // Derive realistic gyro deg/s (clamped to QMI8658 +/- 2048 dps range)
        self.gx_dps = (d_pitch / dt).clamp(-2048.0, 2048.0);
        self.gy_dps = (d_roll / dt).clamp(-2048.0, 2048.0);
        self.gz_dps = (d_yaw / dt).clamp(-2048.0, 2048.0);

        // Tangential acceleration flick impulse
        self.linear_ax = (self.gy_dps * 0.0025).clamp(-4.0, 4.0);
        self.linear_ay = (-self.gx_dps * 0.0025).clamp(-4.0, 4.0);
    }

    /// Trigger a realistic smartwatch "shake" gesture (high-G alternating oscillation).
    pub fn trigger_shake(&mut self) {
        self.shake_timer = 0.55;
    }

    /// Trigger a realistic smartwatch "wrist raise to wake" gesture.
    pub fn trigger_wrist_raise(&mut self) {
        self.wrist_raise_timer = 0.65;
    }

    /// Feed a real physical 6-axis IMU sample (e.g. Android Accelerometer in `g` + Gyroscope in `deg/s`).
    /// Updates display pitch/roll only when no synthetic animation (`wrist_raise` / `auto_spin`)
    /// is overriding orientation, and never clobbers active shake gyro impulses.
    pub fn set_external_sample(&mut self, sample: ImuSample) {
        let clamped = ImuSample {
            ax: sample.ax.clamp(-16.0, 16.0),
            ay: sample.ay.clamp(-16.0, 16.0),
            az: sample.az.clamp(-16.0, 16.0),
            gx: sample.gx.clamp(-2048.0, 2048.0),
            gy: sample.gy.clamp(-2048.0, 2048.0),
            gz: sample.gz.clamp(-2048.0, 2048.0),
            temp_c: sample.temp_c,
        };
        if !self.auto_spin && self.wrist_raise_timer <= 0.0 {
            self.pitch_deg = clamped.ay.atan2(clamped.az).to_degrees();
            let yz = (clamped.ay * clamped.ay + clamped.az * clamped.az).sqrt();
            self.roll_deg = (-clamped.ax).atan2(yz).to_degrees();
            if self.shake_timer <= 0.0 {
                self.gx_dps = clamped.gx;
                self.gy_dps = clamped.gy;
                self.gz_dps = clamped.gz;
            }
        }
        self.temp_c = clamped.temp_c;
        self.external_sample = Some(clamped);
    }

    /// Disable live hardware IMU override and return to the virtual 3D drag rig.
    pub fn clear_external_sample(&mut self) {
        self.external_sample = None;
    }

    /// Returns `true` when fed by a live hardware sensor (e.g. Android phone IMU).
    pub fn is_external_active(&self) -> bool {
        self.external_sample.is_some()
    }

    /// Reset watch flat face-up on desk (Z = +1g).
    pub fn reset_flat(&mut self) {
        self.pitch_deg = 0.0;
        self.roll_deg = 0.0;
        self.yaw_deg = 0.0;
        self.gx_dps = 0.0;
        self.gy_dps = 0.0;
        self.gz_dps = 0.0;
        self.linear_ax = 0.0;
        self.linear_ay = 0.0;
        self.linear_az = 0.0;
        self.auto_spin = false;
        self.shake_timer = 0.0;
        self.wrist_raise_timer = 0.0;
        self.external_sample = None;
    }

    /// Advance 3D IMU physics by `dt_s` seconds (damping gyro/linear impulses, running active animations).
    pub fn step(&mut self, dt_s: f32) {
        let dt = dt_s.clamp(0.0, 0.1);

        if self.auto_spin {
            let speed = 55.0; // deg/s
            self.yaw_deg = wrap_deg(self.yaw_deg + speed * dt);
            self.pitch_deg = 28.0 * (self.yaw_deg.to_radians() * 1.5).sin();
            self.roll_deg = 28.0 * (self.yaw_deg.to_radians() * 1.5).cos();
            self.gz_dps = speed;
            self.gx_dps = 28.0 * 1.5 * speed.to_radians() * (self.yaw_deg.to_radians() * 1.5).cos();
            self.gy_dps =
                -28.0 * 1.5 * speed.to_radians() * (self.yaw_deg.to_radians() * 1.5).sin();
        } else if self.wrist_raise_timer > 0.0 {
            let prev_pitch = self.pitch_deg;
            let prev_roll = self.roll_deg;
            self.wrist_raise_timer = (self.wrist_raise_timer - dt).max(0.0);
            let progress = 1.0 - (self.wrist_raise_timer / 0.65);
            // Smooth S-curve from hanging (-70 roll, -30 pitch) to viewing angle (+38 pitch, 0 roll)
            let smooth = progress * progress * (3.0 - 2.0 * progress);
            self.roll_deg = -70.0 * (1.0 - smooth);
            self.pitch_deg = -30.0 * (1.0 - smooth) + 38.0 * smooth;
            if dt > 1e-4 {
                self.gx_dps = (self.pitch_deg - prev_pitch) / dt;
                self.gy_dps = (self.roll_deg - prev_roll) / dt;
            }
        } else {
            // Smooth exponential decay of angular velocity when user stops dragging
            let decay = (-dt * 12.0).exp();
            self.gx_dps *= decay;
            self.gy_dps *= decay;
            self.gz_dps *= decay;
        }

        if self.shake_timer > 0.0 {
            self.shake_timer = (self.shake_timer - dt).max(0.0);
            let phase = (0.55 - self.shake_timer) * 38.0;
            let env = (self.shake_timer / 0.55).min(1.0);
            self.linear_ax = phase.sin() * 2.8 * env;
            self.linear_ay = phase.cos() * 1.4 * env;
            self.linear_az = (phase * 1.3).sin() * 0.9 * env;
            self.gz_dps = phase.cos() * 260.0 * env;
        } else {
            let decay = (-dt * 14.0).exp();
            self.linear_ax *= decay;
            self.linear_ay *= decay;
            self.linear_az *= decay;
        }
    }

    /// Compute the 3×3 rotation matrix from body coordinates to world coordinates (Z-Y-X Euler).
    pub fn rotation_matrix(&self) -> [[f32; 3]; 3] {
        let (sp, cp) = self.pitch_deg.to_radians().sin_cos();
        let (sr, cr) = self.roll_deg.to_radians().sin_cos();
        let (sy, cy) = self.yaw_deg.to_radians().sin_cos();

        // R = Rz(yaw) * Ry(roll) * Rx(pitch)
        [
            [cy * cr, cy * sr * sp - sy * cp, cy * sr * cp + sy * sp],
            [sy * cr, sy * sr * sp + cy * cp, sy * sr * cp - cy * sp],
            [-sr, cr * sp, cr * cp],
        ]
    }

    /// Sample QMI8658 accelerometer (gravity projected into body frame + linear accel) & gyroscope.
    pub fn sample(&self) -> ImuSample {
        if let Some(ext) = self.external_sample {
            if !self.auto_spin && self.wrist_raise_timer <= 0.0 {
                let shake_active = self.shake_timer > 0.0;
                return ImuSample {
                    ax: (ext.ax + if shake_active { self.linear_ax } else { 0.0 })
                        .clamp(-16.0, 16.0),
                    ay: (ext.ay + if shake_active { self.linear_ay } else { 0.0 })
                        .clamp(-16.0, 16.0),
                    az: (ext.az + if shake_active { self.linear_az } else { 0.0 })
                        .clamp(-16.0, 16.0),
                    gx: ext.gx.clamp(-2048.0, 2048.0),
                    gy: ext.gy.clamp(-2048.0, 2048.0),
                    gz: (ext.gz + if shake_active { self.gz_dps } else { 0.0 })
                        .clamp(-2048.0, 2048.0),
                    temp_c: ext.temp_c,
                };
            }
        }

        // World gravity = [0, 0, +1g]. Body gravity = R^T * [0, 0, 1] = bottom row of R!
        let r = self.rotation_matrix();
        let gx_grav = r[2][0];
        let gy_grav = r[2][1];
        let gz_grav = r[2][2];

        ImuSample {
            ax: (gx_grav + self.linear_ax).clamp(-16.0, 16.0),
            ay: (gy_grav + self.linear_ay).clamp(-16.0, 16.0),
            az: (gz_grav + self.linear_az).clamp(-16.0, 16.0),
            gx: self.gx_dps,
            gy: self.gy_dps,
            gz: self.gz_dps,
            temp_c: self.temp_c,
        }
    }
}

#[inline]
fn wrap_deg(mut deg: f32) -> f32 {
    while deg > 180.0 {
        deg -= 360.0;
    }
    while deg < -180.0 {
        deg += 360.0;
    }
    deg
}
