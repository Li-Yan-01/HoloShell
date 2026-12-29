import type { Location } from "./api";

const city = (code: string, name: string, lat: number, lon: number): Location => ({
  code,
  name,
  lat,
  lon,
});

export const CITIES: Location[] = [
  city("PEK", "北京", 39.9, 116.4),
  city("SHA", "上海", 31.23, 121.47),
  city("CAN", "广州", 23.13, 113.26),
  city("SZX", "深圳", 22.54, 114.06),
  city("HGH", "杭州", 30.27, 120.16),
  city("CTU", "成都", 30.57, 104.07),
  city("HKG", "香港", 22.32, 114.17),
  city("TPE", "台北", 25.03, 121.57),
  city("TYO", "东京", 35.68, 139.76),
  city("OSA", "大阪", 34.69, 135.5),
  city("SEL", "首尔", 37.57, 126.98),
  city("SIN", "新加坡", 1.35, 103.82),
  city("BKK", "曼谷", 13.76, 100.5),
  city("JKT", "雅加达", -6.21, 106.85),
  city("BOM", "孟买", 19.08, 72.88),
  city("DXB", "迪拜", 25.2, 55.27),
  city("SYD", "悉尼", -33.87, 151.21),
  city("MOW", "莫斯科", 55.76, 37.62),
  city("FRA", "法兰克福", 50.11, 8.68),
  city("AMS", "阿姆斯特丹", 52.37, 4.9),
  city("LON", "伦敦", 51.51, -0.13),
  city("PAR", "巴黎", 48.86, 2.35),
  city("STO", "斯德哥尔摩", 59.33, 18.07),
  city("NYC", "纽约", 40.71, -74.01),
  city("IAD", "阿什本", 39.04, -77.49),
  city("YYZ", "多伦多", 43.65, -79.38),
  city("CHI", "芝加哥", 41.88, -87.63),
  city("DFW", "达拉斯", 32.78, -96.8),
  city("SFO", "旧金山", 37.77, -122.42),
  city("LAX", "洛杉矶", 34.05, -118.24),
  city("SEA", "西雅图", 47.61, -122.33),
  city("GRU", "圣保罗", -23.55, -46.63),
  city("JNB", "约翰内斯堡", -26.2, 28.05),
];

export const cityByCode = (code: string) => CITIES.find((c) => c.code === code);
