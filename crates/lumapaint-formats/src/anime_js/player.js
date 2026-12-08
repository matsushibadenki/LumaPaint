const messages = {
  en: { play: 'Play', pause: 'Pause', frame: 'Frame', picture: 'Animation' },
  ja: { play: '再生', pause: '一時停止', frame: 'フレーム', picture: 'アニメーション' },
  'zh-CN': { play: '播放', pause: '暂停', frame: '帧', picture: '动画' },
};
const language = navigator.language.toLowerCase().split('-')[0];
const locale = language === 'ja' ? 'ja' : language === 'zh' ? 'zh-CN' : 'en';
const labels = messages[locale];
document.documentElement.lang = locale;

const { width, height, fps, looping } = settings;
const last = frameAssets.length - 1;
const frameTime = 1000 / fps;
const picture = document.querySelector('#picture');
const play = document.querySelector('#play');
const seek = document.querySelector('#seek');
const counter = document.querySelector('#frame');
picture.width = width;
picture.height = height;
picture.alt = labels.picture;
seek.max = last;
seek.setAttribute('aria-label', labels.frame);
play.disabled = seek.disabled = last === 0;

let currentFrame;
let currentAsset;
function showFrame(index) {
  if (index === currentFrame) return;
  currentFrame = index;
  const asset = frameAssets[index];
  if (asset !== currentAsset) {
    picture.src = assets[asset];
    currentAsset = asset;
  }
  seek.value = index;
  counter.value = `${index + 1} / ${last + 1}`;
  seek.setAttribute('aria-valuetext', counter.value);
}

const timer = anime.createTimer({
  duration: frameAssets.length * frameTime,
  loop: looping,
  autoplay: false,
  onUpdate: clock => showFrame(Math.min(last, Math.floor(clock.iterationCurrentTime / frameTime))),
  onComplete: () => {
    showFrame(last);
    play.textContent = labels.play;
  },
});

play.textContent = labels.play;
showFrame(0);
play.addEventListener('click', () => {
  if (timer.completed) {
    showFrame(0);
    timer.restart();
  } else if (timer.paused) {
    timer.resume();
  } else {
    timer.pause();
  }
  play.textContent = timer.paused ? labels.play : labels.pause;
});

seek.addEventListener('input', () => {
  const index = seek.valueAsNumber;
  // Move inside the selected frame so rounding at non-integer frame times
  // cannot display its neighbor, including when playback resumes.
  timer.seek((index + 0.5) * frameTime, true);
  showFrame(index);
});
