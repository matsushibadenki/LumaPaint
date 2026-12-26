const fs = require('node:fs');
const vm = require('node:vm');
const assert = require('node:assert/strict');
const runtimeModule = {exports:{}};
vm.runInNewContext(fs.readFileSync(process.argv[2], 'utf8'), {module:runtimeModule,exports:runtimeModule.exports,performance,setTimeout,clearTimeout,setImmediate,clearImmediate,console});
const anime = runtimeModule.exports;
const player = fs.readFileSync(process.argv[3], 'utf8');
let cases = 0;
for (const [language, playLabel, frameLabel] of [['en-US','Play','Frame'],['ja-JP','再生','フレーム'],['zh-CN','播放','帧']]) {
  for (const fps of [24,120]) {
    let writes = 0;
    const elements = Object.fromEntries(['#picture','#play','#seek','#frame'].map(id => [id, {events:{},setAttribute(k,v){this[k]=v},addEventListener(k,v){this.events[k]=v}}]));
    Object.defineProperty(elements['#picture'],'src',{get(){return this.source},set(v){this.source=v;writes++}});
    const context = {anime,navigator:{language},document:{documentElement:{},querySelector:id=>elements[id]}};
    vm.runInNewContext(`const assets=['first','second']; const frameAssets=[0,0,1,0]; const settings={width:10,height:20,fps:${fps},looping:false};\n${player}\nglobalThis.clock=timer;`,context);
    assert.equal(elements['#play'].textContent,playLabel);
    assert.equal(elements['#seek']['aria-label'],frameLabel);
    assert.equal(writes,1);
    for (const [frame,asset,expectedWrites] of [[1,'first',1],[2,'second',2],[3,'first',3]]) {
      elements['#seek'].valueAsNumber=frame;
      elements['#seek'].events.input();
      assert.equal(elements['#picture'].src,asset);
      assert.equal(writes,expectedWrites);
      assert.equal(elements['#frame'].value,`${frame+1} / 4`);
    }
    context.clock.seek(0,false);
    assert.equal(elements['#picture'].src,'first');
    context.clock.seek(2.2*1000/fps,false);
    assert.equal(elements['#picture'].src,'second');
    elements['#play'].events.click();
    assert.equal(context.clock.paused,false);
    elements['#play'].events.click();
    assert.equal(context.clock.paused,true);
    context.clock.seek(4*1000/fps,false);
    assert.equal(elements['#frame'].value,'4 / 4');
    assert.equal(elements['#play'].textContent,playLabel);
    context.clock.pause();
    cases++;
  }
}
anime.engine.pause();
console.log(`Anime.js ${anime.version}: ${cases} real-runtime player cases passed (held frames, seek, clock updates, play/pause, completion, en/ja/zh-CN).`);
