// Fichier GÉNÉRÉ par web/azgaar/themes.mjs : ne pas modifier à la main.
// Valeurs issues des préréglages de style d'Azgaar Fantasy Map Generator (MIT).
/* eslint-disable */
import type { AzgaarThemeId, MapTheme } from './mapTheme';

export const MAP_THEMES: Record<AzgaarThemeId, MapTheme> = {
  "default": {
    "id": "default",
    "dark": false,
    "ocean": {
      "base": "#466eab",
      "bands": {
        "render": false,
        "count": 5,
        "color": "#575448",
        "shore": "#b9b6a1",
        "opacity": 1
      }
    },
    "land": {
      "fill": "#eef6fb"
    },
    "biomes": {
      "opacity": 1,
      "blur": 0
    },
    "states": {
      "opacity": 0.4
    },
    "coast": {
      "stroke": "#1f3846",
      "width": 0.3,
      "opacity": 0.7
    },
    "lakes": {
      "fill": "#a6c1fd",
      "stroke": "#5f799d",
      "opacity": 0.5
    },
    "rivers": {
      "fill": "#5d97bb",
      "opacity": 1
    },
    "borders": {
      "stroke": "#56566d",
      "width": 1,
      "dash": "2",
      "opacity": 0.8,
      "linecap": "butt"
    },
    "relief": {
      "opacity": 1,
      "set": "simple",
      "size": 1,
      "stroke": "#5c5c70"
    },
    "labels": {
      "font": "\"Almendra SC\", Georgia, serif",
      "fill": "#3e3e4b",
      "halo": "#ffffff",
      "haloOpacity": 0.8
    },
    "burgs": {
      "fill": "#ffffff",
      "stroke": "#3e3e4b"
    },
    "routes": {
      "stroke": "#d06324",
      "width": 0.7,
      "dash": "2",
      "opacity": 0.9
    },
    "fog": {
      "fill": "#30426f"
    },
    "texture": null,
    "vignette": {
      "fill": "#000000",
      "opacity": 0.3
    },
    "filter": null
  },
  "ancient": {
    "id": "ancient",
    "dark": false,
    "ocean": {
      "base": "#e1d0bc",
      "bands": {
        "render": true,
        "count": 2,
        "color": "#b4b4af",
        "shore": "#b9b6a1",
        "opacity": 1
      }
    },
    "land": {
      "fill": "#e3dfce"
    },
    "biomes": {
      "opacity": 1,
      "blur": 0
    },
    "states": {
      "opacity": 0.2
    },
    "coast": {
      "stroke": "#928472",
      "width": 0.3,
      "opacity": 1
    },
    "lakes": {
      "fill": "#c8d6e0",
      "stroke": "#968d6e",
      "opacity": 0.6
    },
    "rivers": {
      "fill": "#a69b7d",
      "opacity": 1
    },
    "borders": {
      "stroke": "#56566d",
      "width": 1,
      "dash": "2",
      "opacity": 0.8,
      "linecap": "butt"
    },
    "relief": {
      "opacity": 1,
      "set": "illustrated",
      "size": 0.7,
      "stroke": "#4e2b13"
    },
    "labels": {
      "font": "\"UnifrakturMaguntia\", Georgia, serif",
      "fill": "#3e3e4b",
      "halo": "#ffffff",
      "haloOpacity": 0.8
    },
    "burgs": {
      "fill": "#e59189",
      "stroke": "#4d3f36"
    },
    "routes": {
      "stroke": "#8d502a",
      "width": 0.8,
      "dash": "3",
      "opacity": 0.7
    },
    "fog": {
      "fill": "#30426f"
    },
    "texture": {
      "href": "themes/textures/antique-small.jpg",
      "opacity": 0.6,
      "over": "all"
    },
    "vignette": {
      "fill": "#000000",
      "opacity": 0.2
    },
    "filter": null
  },
  "atlas": {
    "id": "atlas",
    "dark": false,
    "ocean": {
      "base": "#c7ecff",
      "bands": {
        "render": true,
        "count": 3,
        "color": "#0089ca",
        "shore": "#a6d4ef",
        "opacity": 0.5
      }
    },
    "land": {
      "fill": "#fbfaf5"
    },
    "biomes": {
      "opacity": 1,
      "blur": 0
    },
    "states": {
      "opacity": 0.2
    },
    "coast": {
      "stroke": "#0089ca",
      "width": 0.6,
      "opacity": 1
    },
    "lakes": {
      "fill": "#d2ebf7",
      "stroke": "#0089ca",
      "opacity": 1
    },
    "rivers": {
      "fill": "#0089ca",
      "opacity": 1
    },
    "borders": {
      "stroke": "#2e1638",
      "width": 1,
      "dash": "4 2 0 2",
      "opacity": 1,
      "linecap": "square"
    },
    "relief": {
      "opacity": 1,
      "set": "simple",
      "size": 1,
      "stroke": "#5c5c70"
    },
    "labels": {
      "font": "Georgia, serif",
      "fill": "#000000",
      "halo": "#ffffff",
      "haloOpacity": 0.8
    },
    "burgs": {
      "fill": "#ffffff",
      "stroke": "#000000"
    },
    "routes": {
      "stroke": "#dc2a1e",
      "width": 1,
      "dash": "",
      "opacity": 1
    },
    "fog": {
      "fill": "#30426f"
    },
    "texture": {
      "href": "themes/textures/plaster.jpg",
      "opacity": 0.1,
      "over": "land"
    },
    "vignette": {
      "fill": "#000000",
      "opacity": 0.2
    },
    "filter": null
  },
  "cinderwood": {
    "id": "cinderwood",
    "dark": false,
    "ocean": {
      "base": "#77705e",
      "bands": {
        "render": true,
        "count": 4,
        "color": "#575448",
        "shore": "#b9b6a1",
        "opacity": 1
      }
    },
    "land": {
      "fill": "#cfc7af"
    },
    "biomes": {
      "opacity": 0.3,
      "blur": 0
    },
    "states": {
      "opacity": 0.2
    },
    "coast": {
      "stroke": "#575448",
      "width": 0.6,
      "opacity": 1
    },
    "lakes": {
      "fill": "#5e878d",
      "stroke": "#69758c",
      "opacity": 0.5
    },
    "rivers": {
      "fill": "#8a9084",
      "opacity": 0.9
    },
    "borders": {
      "stroke": "#7a6a4f",
      "width": 0.5,
      "dash": "3 1.2 0.5 1.2",
      "opacity": 0.7,
      "linecap": "round"
    },
    "relief": {
      "opacity": 0.95,
      "set": "illustrated",
      "size": 0.75,
      "stroke": "#6d5a3d"
    },
    "labels": {
      "font": "\"Cinzel\", Georgia, serif",
      "fill": "#8a2e28",
      "halo": "#d3c9ae",
      "haloOpacity": 1
    },
    "burgs": {
      "fill": "#d7cdb5",
      "stroke": "#66543e"
    },
    "routes": {
      "stroke": "#7c684c",
      "width": 0.4,
      "dash": "2 1",
      "opacity": 0.8
    },
    "fog": {
      "fill": "#3a3128"
    },
    "texture": {
      "href": "themes/textures/antique-small.jpg",
      "opacity": 0.2,
      "over": "all"
    },
    "vignette": {
      "fill": "#2f2418",
      "opacity": 0.55
    },
    "filter": null
  },
  "clean": {
    "id": "clean",
    "dark": false,
    "ocean": {
      "base": "#aadaff",
      "bands": {
        "render": false,
        "count": 5,
        "color": "#575448",
        "shore": "#b9b6a1",
        "opacity": 1
      }
    },
    "land": {
      "fill": "#eeedeb"
    },
    "biomes": {
      "opacity": 0.5,
      "blur": 7
    },
    "states": {
      "opacity": 0.3
    },
    "coast": {
      "stroke": "#595959",
      "width": 0.4,
      "opacity": 0.6
    },
    "lakes": {
      "fill": "#aadaff",
      "stroke": "#5f799d",
      "opacity": 0.5
    },
    "rivers": {
      "fill": "#aadaff",
      "opacity": 1
    },
    "borders": {
      "stroke": "#414141",
      "width": 0.7,
      "dash": "",
      "opacity": 0.8,
      "linecap": "butt"
    },
    "relief": {
      "opacity": 1,
      "set": "simple",
      "size": 1,
      "stroke": "#5c5c70"
    },
    "labels": {
      "font": "Arial, Helvetica, sans-serif",
      "fill": "#414141",
      "halo": "#ffffff",
      "haloOpacity": 0.8
    },
    "burgs": {
      "fill": "#ffffff",
      "stroke": "#3e3e4b"
    },
    "routes": {
      "stroke": "#f6d068",
      "width": 0.7,
      "dash": "",
      "opacity": 0.9
    },
    "fog": {
      "fill": "#ffffff"
    },
    "texture": {
      "href": "themes/textures/plaster.jpg",
      "opacity": 0.2,
      "over": "land"
    },
    "vignette": null,
    "filter": null
  },
  "cyberpunk": {
    "id": "cyberpunk",
    "dark": true,
    "ocean": {
      "base": "#05001f",
      "bands": {
        "render": false,
        "count": 5,
        "color": "#575448",
        "shore": "#b9b6a1",
        "opacity": 1
      }
    },
    "land": {
      "fill": "#04011e"
    },
    "biomes": {
      "opacity": 0.7,
      "blur": 0
    },
    "states": {
      "opacity": 0
    },
    "coast": {
      "stroke": "#1f3846",
      "width": 0.7,
      "opacity": 0.6
    },
    "lakes": {
      "fill": "#381579",
      "stroke": "#47228c",
      "opacity": 0.9
    },
    "rivers": {
      "fill": "#6738bc",
      "opacity": 1
    },
    "borders": {
      "stroke": "#ffffff",
      "width": 1,
      "dash": "3",
      "opacity": 1,
      "linecap": "round"
    },
    "relief": {
      "opacity": 0.3,
      "set": "simple",
      "size": 1,
      "stroke": "#5c5c70"
    },
    "labels": {
      "font": "\"Orbitron\", Arial, sans-serif",
      "fill": "#ffffff",
      "halo": "#ffffff",
      "haloOpacity": 0.8
    },
    "burgs": {
      "fill": "#ffffff",
      "stroke": "#444444"
    },
    "routes": {
      "stroke": "#c44ac0",
      "width": 0.9,
      "dash": "2 3",
      "opacity": 1
    },
    "fog": {
      "fill": "#1b1423"
    },
    "texture": {
      "href": "themes/textures/mercury-small.jpg",
      "opacity": 0.2,
      "over": "water"
    },
    "vignette": null,
    "filter": null
  },
  "darkSeas": {
    "id": "darkSeas",
    "dark": false,
    "ocean": {
      "base": "#00254d",
      "bands": {
        "render": false,
        "count": 5,
        "color": "#575448",
        "shore": "#b9b6a1",
        "opacity": 1
      }
    },
    "land": {
      "fill": "#eef6fb"
    },
    "biomes": {
      "opacity": 1,
      "blur": 0
    },
    "states": {
      "opacity": 0.5
    },
    "coast": {
      "stroke": "#028ac9",
      "width": 1,
      "opacity": 1
    },
    "lakes": {
      "fill": "#337379",
      "stroke": "#236369",
      "opacity": 1
    },
    "rivers": {
      "fill": "#00254c",
      "opacity": 1
    },
    "borders": {
      "stroke": "#000000",
      "width": 1.25,
      "dash": "",
      "opacity": 1,
      "linecap": "butt"
    },
    "relief": {
      "opacity": 1,
      "set": "stickers",
      "size": 0.8,
      "stroke": "#5c5c70"
    },
    "labels": {
      "font": "\"Lugrasimo\", \"Comic Sans MS\", cursive",
      "fill": "#000000",
      "halo": "#ffffff",
      "haloOpacity": 0.8
    },
    "burgs": {
      "fill": "#000000",
      "stroke": "#000000"
    },
    "routes": {
      "stroke": "#ff6000",
      "width": 1.25,
      "dash": "",
      "opacity": 1
    },
    "fog": {
      "fill": "#30426f"
    },
    "texture": {
      "href": "themes/textures/plaster.jpg",
      "opacity": 0.2,
      "over": "land"
    },
    "vignette": {
      "fill": "#000000",
      "opacity": 0.2
    },
    "filter": null
  },
  "frostbite": {
    "id": "frostbite",
    "dark": false,
    "ocean": {
      "base": "#3b5763",
      "bands": {
        "render": true,
        "count": 3,
        "color": "#8fa5a3",
        "shore": "#a9bdb6",
        "opacity": 0.7
      }
    },
    "land": {
      "fill": "#cddce0"
    },
    "biomes": {
      "opacity": 0.8,
      "blur": 3
    },
    "states": {
      "opacity": 0.3
    },
    "coast": {
      "stroke": "#46524a",
      "width": 0.5,
      "opacity": 1
    },
    "lakes": {
      "fill": "#5f8290",
      "stroke": "#3e5a62",
      "opacity": 1
    },
    "rivers": {
      "fill": "#3a6272",
      "opacity": 1
    },
    "borders": {
      "stroke": "#367d9b",
      "width": 1,
      "dash": "0.1 1.8",
      "opacity": 0.85,
      "linecap": "round"
    },
    "relief": {
      "opacity": 0.7,
      "set": "gray",
      "size": 1,
      "stroke": "#999999"
    },
    "labels": {
      "font": "\"Iceberg\", Arial, sans-serif",
      "fill": "#d8e6ec",
      "halo": "#f6fbfc",
      "haloOpacity": 0.8
    },
    "burgs": {
      "fill": "#8fa7b6",
      "stroke": "#22394a"
    },
    "routes": {
      "stroke": "#7a5c3e",
      "width": 0.45,
      "dash": "1.5 1",
      "opacity": 1
    },
    "fog": {
      "fill": "#3a3128"
    },
    "texture": {
      "href": "themes/textures/gray-paper.jpg",
      "opacity": 0.18,
      "over": "all"
    },
    "vignette": {
      "fill": "#586f7a",
      "opacity": 1
    },
    "filter": null
  },
  "gloom": {
    "id": "gloom",
    "dark": false,
    "ocean": {
      "base": "#4e6964",
      "bands": {
        "render": true,
        "count": 1,
        "color": "#667280",
        "shore": "#acbebd",
        "opacity": 1
      }
    },
    "land": {
      "fill": "#e0e0e0"
    },
    "biomes": {
      "opacity": 1,
      "blur": 5
    },
    "states": {
      "opacity": 0.4
    },
    "coast": {
      "stroke": "#1f3846",
      "width": 0.7,
      "opacity": 0.6
    },
    "lakes": {
      "fill": "#a6c1fd",
      "stroke": "#5f799d",
      "opacity": 0.5
    },
    "rivers": {
      "fill": "#779582",
      "opacity": 1
    },
    "borders": {
      "stroke": "#56566d",
      "width": 1,
      "dash": "2",
      "opacity": 1,
      "linecap": "butt"
    },
    "relief": {
      "opacity": 0.9,
      "set": "simple",
      "size": 1,
      "stroke": "#5c5c70"
    },
    "labels": {
      "font": "\"Underdog\", \"Comic Sans MS\", cursive",
      "fill": "#3e3e4b",
      "halo": "#ffffff",
      "haloOpacity": 0.8
    },
    "burgs": {
      "fill": "#8c8c8c",
      "stroke": "#4d3f36"
    },
    "routes": {
      "stroke": "#8b4418",
      "width": 0.9,
      "dash": "2 3",
      "opacity": 1
    },
    "fog": {
      "fill": "#1b1423"
    },
    "texture": {
      "href": "themes/textures/iran-small.jpg",
      "opacity": 0.8,
      "over": "land"
    },
    "vignette": {
      "fill": "#042603",
      "opacity": 0.5
    },
    "filter": null
  },
  "ink": {
    "id": "ink",
    "dark": false,
    "ocean": {
      "base": "#f2f2f2",
      "bands": {
        "render": true,
        "count": 1,
        "color": "#000000",
        "shore": "#ffffff",
        "opacity": 0.7
      }
    },
    "land": {
      "fill": "#ffffff"
    },
    "biomes": {
      "opacity": 0.15,
      "blur": 5
    },
    "states": {
      "opacity": 0.1
    },
    "coast": {
      "stroke": "#000000",
      "width": 0.45,
      "opacity": 1
    },
    "lakes": {
      "fill": "#a6c1fd",
      "stroke": "#5f799d",
      "opacity": 0.5
    },
    "rivers": {
      "fill": "#000000",
      "opacity": 1
    },
    "borders": {
      "stroke": "#000000",
      "width": 0.6,
      "dash": "4 1.5 0.6 1.5",
      "opacity": 1,
      "linecap": "butt"
    },
    "relief": {
      "opacity": 1,
      "set": "simple",
      "size": 1.2,
      "stroke": "#5c5c70"
    },
    "labels": {
      "font": "\"Times New Roman\", Times, serif",
      "fill": "#000000",
      "halo": "#ffffff",
      "haloOpacity": 1
    },
    "burgs": {
      "fill": "#000000",
      "stroke": "#ffffff"
    },
    "routes": {
      "stroke": "#000000",
      "width": 0.45,
      "dash": "2 1",
      "opacity": 1
    },
    "fog": {
      "fill": "#ffffff"
    },
    "texture": {
      "href": "themes/textures/gray-paper.jpg",
      "opacity": 0.2,
      "over": "land"
    },
    "vignette": {
      "fill": "#000000",
      "opacity": 0.2
    },
    "filter": null
  },
  "light": {
    "id": "light",
    "dark": false,
    "ocean": {
      "base": "#8dc1c8",
      "bands": {
        "render": false,
        "count": 5,
        "color": "#575448",
        "shore": "#b9b6a1",
        "opacity": 1
      }
    },
    "land": {
      "fill": "#f9f2ea"
    },
    "biomes": {
      "opacity": 0.5,
      "blur": 0
    },
    "states": {
      "opacity": 0.2
    },
    "coast": {
      "stroke": "#5e5e5e",
      "width": 0.4,
      "opacity": 1
    },
    "lakes": {
      "fill": "#98cdc4",
      "stroke": "#719892",
      "opacity": 1
    },
    "rivers": {
      "fill": "#6d94ba",
      "opacity": 1
    },
    "borders": {
      "stroke": "#4c483e",
      "width": 1,
      "dash": "2",
      "opacity": 0.8,
      "linecap": "square"
    },
    "relief": {
      "opacity": 0.6,
      "set": "colored",
      "size": 1,
      "stroke": "#23343f"
    },
    "labels": {
      "font": "\"IM Fell English\", Georgia, serif",
      "fill": "#3a3a3a",
      "halo": "#ffffff",
      "haloOpacity": 0.8
    },
    "burgs": {
      "fill": "#ffffff",
      "stroke": "#3e3e4b"
    },
    "routes": {
      "stroke": "#95481a",
      "width": 0.8,
      "dash": "2",
      "opacity": 0.8
    },
    "fog": {
      "fill": "#30426f"
    },
    "texture": {
      "href": "themes/textures/plaster.jpg",
      "opacity": 0.4,
      "over": "all"
    },
    "vignette": {
      "fill": "#000000",
      "opacity": 0.15
    },
    "filter": null
  },
  "monochrome": {
    "id": "monochrome",
    "dark": true,
    "ocean": {
      "base": "#000000",
      "bands": {
        "render": false,
        "count": 5,
        "color": "#575448",
        "shore": "#b9b6a1",
        "opacity": 1
      }
    },
    "land": {
      "fill": "#000000"
    },
    "biomes": {
      "opacity": 1,
      "blur": 5
    },
    "states": {
      "opacity": 0.4
    },
    "coast": {
      "stroke": "#1f3846",
      "width": 0,
      "opacity": 1
    },
    "lakes": {
      "fill": "#000000",
      "stroke": "#515151",
      "opacity": 1
    },
    "rivers": {
      "fill": "#111111",
      "opacity": 1
    },
    "borders": {
      "stroke": "#56566d",
      "width": 1,
      "dash": "2",
      "opacity": 1,
      "linecap": "butt"
    },
    "relief": {
      "opacity": 1,
      "set": "simple",
      "size": 1,
      "stroke": "#5c5c70"
    },
    "labels": {
      "font": "\"Courier New\", monospace",
      "fill": "#000000",
      "halo": "#ffffff",
      "haloOpacity": 0
    },
    "burgs": {
      "fill": "#ffffff",
      "stroke": "#3e3e4b"
    },
    "routes": {
      "stroke": "#d06324",
      "width": 0.7,
      "dash": "2",
      "opacity": 0.9
    },
    "fog": {
      "fill": "#30426f"
    },
    "texture": {
      "href": "themes/textures/plaster.jpg",
      "opacity": 0.2,
      "over": "land"
    },
    "vignette": {
      "fill": "#000000",
      "opacity": 0.3
    },
    "filter": "grayscale"
  },
  "night": {
    "id": "night",
    "dark": true,
    "ocean": {
      "base": "#000000",
      "bands": {
        "render": false,
        "count": 5,
        "color": "#575448",
        "shore": "#b9b6a1",
        "opacity": 1
      }
    },
    "land": {
      "fill": "#04121a"
    },
    "biomes": {
      "opacity": 1,
      "blur": 0
    },
    "states": {
      "opacity": 0.07
    },
    "coast": {
      "stroke": "#1f3846",
      "width": 0.5,
      "opacity": 0.5
    },
    "lakes": {
      "fill": "#00050a",
      "stroke": "#000000",
      "opacity": 0.62
    },
    "rivers": {
      "fill": "#00050a",
      "opacity": 1
    },
    "borders": {
      "stroke": "#ffffff",
      "width": 0.67,
      "dash": "",
      "opacity": 0.4,
      "linecap": "square"
    },
    "relief": {
      "opacity": 0.54,
      "set": "simple",
      "size": 1,
      "stroke": "#5c5c70"
    },
    "labels": {
      "font": "\"Courier New\", monospace",
      "fill": "#dbdbe1",
      "halo": "#000000",
      "haloOpacity": 0.8
    },
    "burgs": {
      "fill": "#ffffff",
      "stroke": "#000000"
    },
    "routes": {
      "stroke": "#7f96f0",
      "width": 0.75,
      "dash": "",
      "opacity": 0.72
    },
    "fog": {
      "fill": "#000000"
    },
    "texture": {
      "href": "themes/textures/marble-blue-small.jpg",
      "opacity": 0.1,
      "over": "water"
    },
    "vignette": null,
    "filter": null
  },
  "pale": {
    "id": "pale",
    "dark": false,
    "ocean": {
      "base": "#7ca4b6",
      "bands": {
        "render": false,
        "count": 5,
        "color": "#575448",
        "shore": "#b9b6a1",
        "opacity": 1
      }
    },
    "land": {
      "fill": "#f4f2f0"
    },
    "biomes": {
      "opacity": 0.6,
      "blur": 0
    },
    "states": {
      "opacity": 0.15
    },
    "coast": {
      "stroke": "#242424",
      "width": 0.1,
      "opacity": 1
    },
    "lakes": {
      "fill": "#98b6cd",
      "stroke": "#718798",
      "opacity": 0.8
    },
    "rivers": {
      "fill": "#6dabba",
      "opacity": 1
    },
    "borders": {
      "stroke": "#4c483e",
      "width": 0.8,
      "dash": "1 2.5",
      "opacity": 0.6,
      "linecap": "square"
    },
    "relief": {
      "opacity": 0.8,
      "set": "simple",
      "size": 0.7,
      "stroke": "#5c5c70"
    },
    "labels": {
      "font": "\"Arima Madurai\", Arial, sans-serif",
      "fill": "#3a3a3a",
      "halo": "#ffffff",
      "haloOpacity": 0.8
    },
    "burgs": {
      "fill": "#ffffff",
      "stroke": "#4f4f4f"
    },
    "routes": {
      "stroke": "#d06324",
      "width": 0.6,
      "dash": "1 2",
      "opacity": 0.9
    },
    "fog": {
      "fill": "#30426f"
    },
    "texture": {
      "href": "themes/textures/plaster.jpg",
      "opacity": 0.4,
      "over": "land"
    },
    "vignette": {
      "fill": "#000000",
      "opacity": 0.2
    },
    "filter": null
  },
  "watercolor": {
    "id": "watercolor",
    "dark": false,
    "ocean": {
      "base": "#2d788b",
      "bands": {
        "render": false,
        "count": 5,
        "color": "#575448",
        "shore": "#b9b6a1",
        "opacity": 1
      }
    },
    "land": {
      "fill": "#eef6fb"
    },
    "biomes": {
      "opacity": 0.6,
      "blur": 0
    },
    "states": {
      "opacity": 0.45
    },
    "coast": {
      "stroke": "#1f3846",
      "width": 0.7,
      "opacity": 0.5
    },
    "lakes": {
      "fill": "#a6c1fd",
      "stroke": "#5f799d",
      "opacity": 0.5
    },
    "rivers": {
      "fill": "#2e89c2",
      "opacity": 1
    },
    "borders": {
      "stroke": "#56566d",
      "width": 1,
      "dash": "3",
      "opacity": 0.6,
      "linecap": "butt"
    },
    "relief": {
      "opacity": 1,
      "set": "gray",
      "size": 1,
      "stroke": "#999999"
    },
    "labels": {
      "font": "\"Comfortaa\", Arial, sans-serif",
      "fill": "#043449",
      "halo": "#ffffff",
      "haloOpacity": 0.8
    },
    "burgs": {
      "fill": "#ffffff",
      "stroke": "#3e3e4b"
    },
    "routes": {
      "stroke": "#969696",
      "width": 0.7,
      "dash": "",
      "opacity": 0.9
    },
    "fog": {
      "fill": "#8398ce"
    },
    "texture": {
      "href": "themes/textures/plaster.jpg",
      "opacity": 0.2,
      "over": "land"
    },
    "vignette": {
      "fill": "#000000",
      "opacity": 0.2
    },
    "filter": null
  }
};
