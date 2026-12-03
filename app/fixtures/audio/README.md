# Audio test fixtures

- `tone-gap-tone.opus` (15 KB): 3 s, 48 kHz stereo, the right channel at half the left's level:
  1 s of 440 Hz, 1 s of silence, 1 s of 880 Hz. Made with ffmpeg 8 and libopus:

  ```
  ffmpeg -f lavfi -i "aevalsrc=if(lt(t\,1)\,0.5*sin(2*PI*440*t)\,if(lt(t\,2)\,0\,0.5*sin(2*PI*880*t)))|if(lt(t\,1)\,0.25*sin(2*PI*440*t)\,if(lt(t\,2)\,0\,0.25*sin(2*PI*880*t))):s=48000:d=3" \
    -c:a libopus -b:a 24k -map_metadata -1 -fflags +bitexact -flags:a +bitexact tone-gap-tone.opus
  ```

  ffmpeg's own decode of it is exactly 144 000 samples per channel (`local::opus` tests check the same).
