// Songwriting guide examples and showcase assets ported from the original app.

export const ACE_KEY_ROOTS = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];
export const ACE_KEYSCALES = ACE_KEY_ROOTS.flatMap((root) => [`${root} major`, `${root} minor`]);
export const ACE_TIME_SIGNATURES = ["2/4", "3/4", "4/4", "6/8"];
export const ACE_LANGUAGES = {
  en: "English",
  es: "Spanish",
  fr: "French",
  de: "German",
  it: "Italian",
  pt: "Portuguese",
  zh: "Chinese",
  ja: "Japanese",
  ko: "Korean",
  hi: "Hindi",
  bn: "Bengali",
  ar: "Arabic",
  tr: "Turkish",
  th: "Thai",
  vi: "Vietnamese",
  sv: "Swedish",
  nl: "Dutch",
  pl: "Polish",
  he: "Hebrew",
};

export const DURATION_LABELS = {
  10: "10 s",
  30: "30 s",
  60: "1 min",
  120: "2 min",
  180: "3 min",
  240: "4 min",
};

export const SONG_EXAMPLES = {porchLight:{title:"Porch Light",audio:"ace-porch-light.mp3",prompt:"Intimate indie folk ballad, fingerpicked acoustic guitar, warm male vocals, gentle waltz feel",lyrics:`[Verse]
The kettle hums a quiet tune
Your coat still hangs beside the door

[Chorus]
So leave the porch light on for me`,duration:60,bpm:76,keyscale:"D major",timesignature:"",language:"en"},cityLights:{title:"City Lights",audio:"ace-city-lights.mp3",prompt:"Upbeat synth-pop, punchy drums, bright female vocals, catchy hook",lyrics:`[Verse]
City lights are humming low
Every window starts to glow

[Chorus]
We run until the morning comes`,duration:60,bpm:118,keyscale:"A minor",timesignature:"",language:"en"},folk:{title:"An indie folk waltz about coming home",prompt:"Intimate indie folk ballad with fingerpicked acoustic guitar, soft upright bass and a distant harmonica, warm male vocals close to the microphone, gentle waltz feel, nostalgic and tender, live room recording with natural reverb",lyrics:`[Intro]

[Verse]
The kettle hums a quiet tune
Your coat still hangs beside the door
I count the stars outside the glass
And wonder what we waited for

[Chorus]
So leave the porch light on for me
I'm coming home by the river road
Through every mile of winter rain
I'll follow where the lanterns glowed

[Outro]
Just leave the porch light on for me`,duration:60,bpm:76,keyscale:"D major",timesignature:"3/4",language:"en"},synthwave:{title:"A synthwave anthem for a night drive",prompt:"Upbeat synthwave pop with pulsing analog bass, shimmering arpeggiated synths and gated reverb drums, confident female lead vocals with stacked harmonies, anthemic chorus, neon night-drive energy, polished 80s-inspired production",lyrics:`[Intro]

[Verse 1]
Streetlights blur across the glass
Radio is turned up loud
Every signal turning green
We are drifting through the crowd

[Pre-Chorus]
Hold on, the night is young (so young)
Feel it rising in the air

[Chorus - anthemic]
We are the LIGHTS on the highway
Burning brighter than the stars (the stars)
Nothing can slow us down tonight
The city's beating in our hearts

[Verse 2]
Chrome reflections, midnight blue
Every heartbeat keeps the time
Leave the past in the rearview
Only forward down the line

[Pre-Chorus]
Hold on, the night is young (so young)
Feel it rising in the air

[Chorus - anthemic]
We are the LIGHTS on the highway
Burning brighter than the stars (the stars)
Nothing can slow us down tonight
The city's beating in our hearts

[Outro]
(Lights on the highway, lights on the highway)`,duration:120,bpm:118,keyscale:"A minor",timesignature:"4/4",language:"en"},lofi:{title:"A lo-fi jazz beat for a rainy night, instrumental",prompt:"Mellow lo-fi hip-hop instrumental with dusty jazz piano chords, a muted upright bass line and laid-back swung drums with brushed snare, vinyl crackle and tape hiss, rainy late-night study mood, warm bedroom production, no vocals",lyrics:"[Instrumental]",duration:60,bpm:82,keyscale:"Eb major",timesignature:"4/4",language:"en"},latin:{title:"Latin pop in Spanish for a summer street party",prompt:"Sunny Latin pop with bright nylon-string guitar strumming, caj\xF3n and congas, a bouncing bass line and trumpet accents, joyful female vocals in Spanish, festive summer-street atmosphere, polished modern production",lyrics:`[Intro]

[Verse]
Las calles huelen a verano
La luna baila en el balc\xF3n
Tu risa enciende la guitarra
Y el barrio entero es tu canci\xF3n

[Chorus]
Ven conmigo a bailar (a bailar)
Que la noche no va a esperar
Suelta el miedo, mueve el coraz\xF3n
BAILA, BAILA bajo este farol

[Outro]
(Ven a bailar, ven a bailar)`,duration:60,bpm:104,keyscale:"E minor",timesignature:"4/4",language:"es"},rock:{title:"A garage rock stomper about a car that won't start",prompt:"Raw garage rock with crunchy overdriven guitars, a driving bass line and loose, loud live drums, gritty male vocals with a shouted gang chorus, rebellious and fun, recorded live in a small room with amp hiss",lyrics:`[Intro]

[Verse]
Turned the key and nothing came
Just a cough and then a sigh
Rusted doors and a faded name
Painted on the passenger side

[Chorus]
Come on, come ON, just turn over
I got somewhere I need to be
Come on, come ON, don't you leave me
Stranded here at a quarter to three

[Bridge]
(Hey! Hey!) Give it one more try
(Hey! Hey!) Give it one more try

[Chorus]
Come on, come ON, just turn over
I got somewhere I need to be
Come on, come ON, don't you leave me
Stranded here at a quarter to three

[Outro]
(Turn over, turn over)`,duration:120,bpm:148,keyscale:"E major",timesignature:"4/4",language:"en"},orchestral:{title:"An epic orchestral theme for a movie trailer, instrumental",prompt:"Epic cinematic orchestral score with soaring strings, heroic French horns, brass stabs and booming taiko drums, a slow build from quiet tension to a triumphant finale, wide Hollywood soundtrack production, no vocals",lyrics:"[Instrumental]",duration:60,bpm:90,keyscale:"D minor",timesignature:"4/4",language:"en"},chanson:{title:"Dreamy French pop about a summer night in Paris",prompt:"Dreamy French bedroom pop with soft electric guitar chords, a warm Rhodes piano, a mellow drum machine and a round bass line, breathy female vocals in French, wistful and romantic, lo-fi home studio production with tape warmth",lyrics:`[Intro]

[Verse]
Le soleil tombe sur la Seine
On marche sans savoir o\xF9 aller
Tes mains sentent la cerise
Et l'\xE9t\xE9 refuse de finir

[Chorus]
Reste encore un peu (un peu)
Sous les lumi\xE8res de Paris
Reste encore un peu
Avant que la nuit nous oublie

[Outro]
(Un peu, un peu)`,duration:60,bpm:92,keyscale:"F major",timesignature:"4/4",language:"fr"},rap:{title:"A boom-bap rap about chasing a dream",prompt:"Classic 90s boom-bap hip-hop with a dusty sampled piano loop, hard-hitting kick and snare, a deep upright bass and vinyl scratches, confident male rap vocals with a laid-back flow, nostalgic and determined, gritty street production",lyrics:`[Intro]

[Verse 1]
Woke up early with a plan in my head
Notebook full of all the things that I said
City noise, that's the beat that I ride
Every no just put more fire inside

[Chorus]
Keep on PUSHING till the morning light
Chasing dreams through the city night
(Keep it moving) never slowing down
This the sound of my hometown

[Verse 2]
Mama told me I could reach any height
So I'm writing every day, every night
Pages turning into records and shows
Where it's heading only heaven knows

[Chorus]
Keep on PUSHING till the morning light
Chasing dreams through the city night
(Keep it moving) never slowing down
This the sound of my hometown

[Outro]
(This the sound of my hometown)`,duration:120,bpm:90,keyscale:"C minor",timesignature:"4/4",language:"en"}};

const SHOWCASE_SOURCE = {image:[{image:"flux-kyoto.webp",width:512,height:512,prompt:"A quiet street in Kyoto in autumn, red maple leaves, wooden houses, soft evening light, film photo"},{image:"dreamlite-fox.webp",width:512,height:512,prompt:"A red fox in fresh snow, watercolor"},{image:"tangerine-cassette.webp",width:1024,height:1024,prompt:"A translucent tangerine cassette and white earbuds on a deep blue background, hard sunlight, sharp shadows, studio photography."},{image:"sunrise-heron.webp",width:1024,height:1024,prompt:"A blue heron in a still lake at sunrise, mist on the water, warm morning light."},{image:"porcelain-bonsai.webp",width:1024,height:1024,prompt:"A tiny porcelain bonsai tree in a cobalt blue pot, splashes of sunlight on the wall."},{image:"fox-under-lanterns.webp",width:1024,height:1024,prompt:"A sleeping fox under paper lanterns, delicate ink and watercolor."},{image:"glass-spectrum.webp",width:1024,height:1024,prompt:"A glass prism splitting white light into a rainbow, a black reflective tabletop."},{image:"bonsai-lighthouse.webp",width:512,height:512,prompt:"A lighthouse on a cliff at dusk, oil painting"},{image:"icy-bonsai.webp",width:512,height:512,prompt:"An icy Bonsai tree, in a rainy forest with snowy mountains in the background, photo realistic"}],edit:[{prompt:"Make it a watercolor painting"},{prompt:"Put a red knitted winter hat on the subject"},{prompt:"Make it night, lit by warm street lights"},{image:"qwen-claymation.webp",width:1024,height:1024,input:"icy-bonsai.webp",prompt:"Turn Picture 1 into a claymation diorama. Keep the snowy mountains and the shape of the bonsai."}],video:[{video:"wan-fox.mp4",frames:81,width:832,height:480,title:"Fox in the snow",prompt:"A red fox trots from left to right across fresh snow in a quiet birch forest. The camera tracks alongside at the fox\u2019s eye level in a single continuous shot. Each paw sinks slightly into the snow and kicks up a small puff. Nearby birch trunks slide past faster than the distant trees. Soft blue winter shadows, warm late-afternoon rim light on the fox\u2019s fur."},{video:"wan-espresso.mp4",frames:81,width:832,height:480,title:"Morning espresso",prompt:"Espresso pours into a white cup by a sunlit window, close-up"},{video:"wan-moon-jelly.mp4",frames:81,width:480,height:832,title:"Moon jellyfish",prompt:"A translucent pink moon jellyfish pulses gently through deep green water"},{video:"wan-cat.mp4",frames:81,width:832,height:480,title:"Tabby in the grass",prompt:"A tabby and white cat walks through grass toward the camera, realistic"}]};

const audioExamples = Object.values(SONG_EXAMPLES)
  .filter((song) => song.audio)
  .map((song) => ({
    ...song,
    mode: "audio",
    id: song.audio,
    url: `assets/${song.audio}`,
  }));

const withAsset = (item, mode) => {
  const file = item.image || item.video || item.audio;
  return {
    ...item,
    mode,
    id: file,
    url: `assets/${file}`,
    ...(item.video ? { posterUrl: `assets/${item.video.replace(".mp4", ".webp")}` } : {}),
    ...(item.input ? { inputUrl: `assets/${item.input}` } : {}),
  };
};

export const SHOWCASE_EXAMPLES = [
  ...SHOWCASE_SOURCE.image.slice(0, 3).map((item) => withAsset(item, "image")),
  ...audioExamples.slice(0, 1),
  ...SHOWCASE_SOURCE.video.slice(0, 1).map((item) => withAsset(item, "video")),
  ...SHOWCASE_SOURCE.image.slice(3, 6).map((item) => withAsset(item, "image")),
  ...SHOWCASE_SOURCE.video.slice(1, 2).map((item) => withAsset(item, "video")),
  ...audioExamples.slice(1),
  ...SHOWCASE_SOURCE.image.slice(6).map((item) => withAsset(item, "image")),
  ...SHOWCASE_SOURCE.video.slice(2).map((item) => withAsset(item, "video")),
  ...SHOWCASE_SOURCE.edit.filter((item) => item.image).map((item) => withAsset(item, "edit")),
];
